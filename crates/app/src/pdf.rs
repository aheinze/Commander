use dualpane_core::tr;
use std::collections::{BTreeMap, HashSet};
use std::io::Read;
use std::path::Path;

use dualpane_core::{CancelToken, SizeHint, VPath};
use dualpane_vfs::Vfs;
use lopdf::{Dictionary, Document, Object, ObjectId, dictionary};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PdfTool {
    Compress,
    Merge,
    ExtractPages,
    SplitPages,
    RotatePages,
    Unlock,
}

#[derive(Clone, Debug)]
pub struct PdfToolOptions {
    pub tool: PdfTool,
    pub page_ranges: String,
    pub rotation: i64,
    pub password: String,
}

pub fn run_pdf_tool(
    vfs: &dyn Vfs,
    sources: &[VPath],
    destination: &VPath,
    options: &PdfToolOptions,
    cancel: &CancelToken,
) -> Result<Vec<VPath>, String> {
    if sources.is_empty() {
        return Err(tr("Select at least one PDF").to_owned());
    }
    if options.tool == PdfTool::Merge {
        if sources.len() < 2 {
            return Err(tr("Select at least two PDFs to merge").to_owned());
        }
        let mut documents = Vec::with_capacity(sources.len());
        for source in sources {
            documents.push(load_document(vfs, source, None, cancel)?);
        }
        let output = unique_pdf_path(vfs, destination, tr("Merged.pdf"));
        save_document(vfs, merge_documents(documents)?, &output)?;
        return Ok(vec![output]);
    }

    let mut outputs = Vec::new();
    for source in sources {
        cancel
            .check()
            .map_err(|_| tr("PDF operation cancelled").to_owned())?;
        let stem = source
            .file_name()
            .and_then(|name| Path::new(name).file_stem())
            .and_then(|name| name.to_str())
            .unwrap_or(tr("Document"));
        match options.tool {
            PdfTool::Compress => {
                let mut document = load_document(vfs, source, None, cancel)?;
                document.compress();
                let output = unique_pdf_path(vfs, destination, &tr!("{stem} compressed.pdf", stem));
                save_document(vfs, document, &output)?;
                outputs.push(output);
            }
            PdfTool::ExtractPages => {
                let mut document = load_document(vfs, source, None, cancel)?;
                let pages = parse_page_ranges(
                    &options.page_ranges,
                    u32::try_from(document.get_pages().len()).unwrap_or(u32::MAX),
                    false,
                )?;
                keep_pages(&mut document, &pages);
                let output = unique_pdf_path(vfs, destination, &tr!("{stem} extracted.pdf", stem));
                save_document(vfs, document, &output)?;
                outputs.push(output);
            }
            PdfTool::SplitPages => {
                let document = load_document(vfs, source, None, cancel)?;
                let count = u32::try_from(document.get_pages().len()).unwrap_or(u32::MAX);
                for page in 1..=count {
                    cancel
                        .check()
                        .map_err(|_| tr("PDF operation cancelled").to_owned())?;
                    let mut page_document = load_document(vfs, source, None, cancel)?;
                    keep_pages(&mut page_document, &[page]);
                    let output =
                        unique_pdf_path(vfs, destination, &format!("{stem} page {page:02}.pdf"));
                    save_document(vfs, page_document, &output)?;
                    outputs.push(output);
                }
            }
            PdfTool::RotatePages => {
                let mut document = load_document(vfs, source, None, cancel)?;
                let count = u32::try_from(document.get_pages().len()).unwrap_or(u32::MAX);
                let pages = parse_page_ranges(&options.page_ranges, count, true)?;
                rotate_pages(&mut document, &pages, options.rotation)?;
                let output = unique_pdf_path(vfs, destination, &tr!("{stem} rotated.pdf", stem));
                save_document(vfs, document, &output)?;
                outputs.push(output);
            }
            PdfTool::Unlock => {
                let document = load_document(vfs, source, Some(&options.password), cancel)?;
                let output = unique_pdf_path(vfs, destination, &tr!("{stem} unlocked.pdf", stem));
                save_document(vfs, document, &output)?;
                outputs.push(output);
            }
            PdfTool::Merge => unreachable!("merge is handled before the source loop"),
        }
    }
    Ok(outputs)
}

fn load_document(
    vfs: &dyn Vfs,
    path: &VPath,
    password: Option<&str>,
    cancel: &CancelToken,
) -> Result<Document, String> {
    let mut reader = vfs.open_read(path).map_err(|error| error.to_string())?;
    let mut bytes = Vec::new();
    reader
        .read_to_end(&mut bytes)
        .map_err(|error| tr!("Could not read {path}: {error}", path, error))?;
    cancel
        .check()
        .map_err(|_| tr("PDF operation cancelled").to_owned())?;
    let mut document = Document::load_mem(&bytes)
        .map_err(|error| tr!("Could not parse PDF {path}: {error}", path, error))?;
    if document.is_encrypted() {
        let Some(password) = password else {
            return Err(tr!("{path} is encrypted; unlock it first", path));
        };
        document
            .decrypt(password)
            .map_err(|error| tr!("Could not unlock {path}: {error}", path, error))?;
    }
    Ok(document)
}

fn save_document(vfs: &dyn Vfs, mut document: Document, output: &VPath) -> Result<(), String> {
    document.prune_objects();
    document.renumber_objects();
    let mut writer = vfs
        .create_write(output, SizeHint::Unknown)
        .map_err(|error| tr!("Could not create {output}: {error}", output, error))?;
    document
        .save_to(&mut writer)
        .map_err(|error| tr!("Could not save {output}: {error}", output, error))?;
    Ok(())
}

/// What a page takes over from the page tree above it when it does not say.
const INHERITED: [&[u8]; 4] = [b"Resources", b"MediaBox", b"CropBox", b"Rotate"];

fn page_attribute(document: &Document, page: ObjectId, key: &[u8]) -> Option<Object> {
    let mut node = document.get_dictionary(page).ok()?;
    // The nodes of a damaged file can point at each other.
    for _ in 0..64 {
        if let Ok(value) = node.get(key) {
            return Some(value.clone());
        }
        let parent = node.get(b"Parent").and_then(Object::as_reference).ok()?;
        node = document.get_dictionary(parent).ok()?;
    }
    None
}

fn merge_documents(documents: Vec<Document>) -> Result<Document, String> {
    let mut max_id = 1;
    let mut pages = Vec::<(ObjectId, Dictionary)>::new();
    let mut objects = BTreeMap::<ObjectId, Object>::new();
    let mut output = Document::with_version("1.5");
    for mut document in documents {
        document.renumber_objects_with(max_id);
        max_id = document.max_id + 1;
        for page_id in document.get_pages().into_values() {
            let mut page = document
                .get_dictionary(page_id)
                .map_err(|error| tr!("Could not read PDF page: {error}", error))?
                .to_owned();
            // The page trees are joined into one, which cannot speak for all.
            for key in INHERITED {
                if let Some(value) = page_attribute(&document, page_id, key) {
                    page.set(key, value);
                }
            }
            pages.push((page_id, page));
        }
        objects.extend(document.objects);
    }
    let mut catalog: Option<(ObjectId, Object)> = None;
    let mut page_tree: Option<ObjectId> = None;
    for (id, object) in objects {
        match object.type_name().unwrap_or(b"") {
            b"Catalog" => catalog = Some((catalog.map_or(id, |value| value.0), object)),
            b"Pages" => page_tree = page_tree.or(Some(id)),
            b"Page" | b"Outlines" | b"Outline" => {}
            _ => {
                output.objects.insert(id, object);
            }
        }
    }
    let pages_id = page_tree.ok_or(tr("PDF page tree is missing"))?;
    let (catalog_id, catalog_object) = catalog.ok_or(tr("PDF catalog is missing"))?;
    let kids = pages
        .iter()
        .map(|(id, _)| Object::Reference(*id))
        .collect::<Vec<_>>();
    output.objects.insert(
        pages_id,
        dictionary! { "Type" => "Pages", "Count" => pages.len() as u32, "Kids" => kids }.into(),
    );
    for (id, mut page) in pages {
        page.set("Parent", pages_id);
        output.objects.insert(id, page.into());
    }
    if let Ok(dictionary) = catalog_object.as_dict() {
        let mut dictionary = dictionary.clone();
        dictionary.set("Pages", pages_id);
        dictionary.remove(b"Outlines");
        output
            .objects
            .insert(catalog_id, Object::Dictionary(dictionary));
    }
    output.trailer.set("Root", catalog_id);
    output.max_id = output.objects.keys().map(|id| id.0).max().unwrap_or(0);
    output.renumber_objects();
    output.adjust_zero_pages();
    Ok(output)
}

fn keep_pages(document: &mut Document, selected_pages: &[u32]) {
    let selected = selected_pages.iter().copied().collect::<HashSet<_>>();
    let delete = document
        .get_pages()
        .keys()
        .copied()
        .filter(|page| !selected.contains(page))
        .collect::<Vec<_>>();
    document.delete_pages(&delete);
}

fn rotate_pages(document: &mut Document, pages: &[u32], rotation: i64) -> Result<(), String> {
    let rotation = match rotation.rem_euclid(360) {
        value @ (90 | 180 | 270) => value,
        _ => return Err(tr("Rotation must be 90, 180, or 270 degrees").to_owned()),
    };
    let page_map = document.get_pages();
    for page in pages {
        let Some(id) = page_map.get(page) else {
            continue;
        };
        let current = page_attribute(document, *id, b"Rotate")
            .and_then(|value| document.dereference(&value).ok()?.1.as_i64().ok())
            .unwrap_or(0);
        let dictionary = document
            .get_object_mut(*id)
            .and_then(Object::as_dict_mut)
            .map_err(|error| tr!("Could not rotate page {page}: {error}", page, error))?;
        dictionary.set("Rotate", (current + rotation).rem_euclid(360));
    }
    Ok(())
}

fn parse_page_ranges(
    input: &str,
    page_count: u32,
    allow_empty_all: bool,
) -> Result<Vec<u32>, String> {
    let input = input.trim();
    if input.is_empty() && allow_empty_all {
        return Ok((1..=page_count).collect());
    }
    if input.is_empty() {
        return Err(tr("Enter pages such as 1-3,5").to_owned());
    }
    let mut pages = Vec::new();
    let mut seen = HashSet::new();
    for token in input
        .split(',')
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        let (start, end) = token.split_once('-').unwrap_or((token, token));
        let start = parse_page(start)?;
        let end = parse_page(end)?;
        if start > end || end > page_count {
            return Err(tr!(
                "Page range {token} is outside this {page_count}-page PDF",
                token,
                page_count
            ));
        }
        for page in start..=end {
            if seen.insert(page) {
                pages.push(page);
            }
        }
    }
    Ok(pages)
}

fn parse_page(value: &str) -> Result<u32, String> {
    value
        .trim()
        .parse::<u32>()
        .ok()
        .filter(|value| *value > 0)
        .ok_or_else(|| tr!("Invalid PDF page number: {value}", value))
}

fn unique_pdf_path(vfs: &dyn Vfs, directory: &VPath, name: &str) -> VPath {
    let initial = directory.join_name(name.as_ref());
    if vfs.stat(&initial, false).is_err() {
        return initial;
    }
    let path = Path::new(name);
    let stem = path
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or(tr("Document"));
    for index in 2..10_000 {
        let candidate = directory.join_name(tr!("{stem} {index}.pdf", stem, index).as_ref());
        if vfs.stat(&candidate, false).is_err() {
            return candidate;
        }
    }
    directory.join_name(tr!("{stem} copy.pdf", stem).as_ref())
}

#[cfg(test)]
mod tests {
    use super::*;
    use dualpane_vfs::LocalFs;

    /// Two pages that leave their size, font and rotation to the page tree.
    fn write_inheriting(path: &Path, size: (i64, i64), rotation: i64, font: &str) {
        let mut document = Document::with_version("1.4");
        let (root, branch) = (document.new_object_id(), document.new_object_id());
        let font = document
            .add_object(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => font });
        let rotation = document.add_object(rotation);
        let pages = [(); 2].map(|()| {
            Object::Reference(
                document.add_object(dictionary! { "Type" => "Page", "Parent" => branch }),
            )
        });
        document.objects.insert(
            branch,
            dictionary! {
                "Type" => "Pages", "Parent" => root, "Count" => 2, "Kids" => pages.to_vec(),
                "Rotate" => rotation,
            }
            .into(),
        );
        document.objects.insert(
            root,
            dictionary! {
                "Type" => "Pages", "Count" => 2, "Kids" => vec![branch.into()],
                "MediaBox" => vec![0.into(), 0.into(), size.0.into(), size.1.into()],
                "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } },
            }
            .into(),
        );
        let catalog = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => root });
        document.trailer.set("Root", catalog);
        document.save(path).unwrap();
    }

    /// Width, rotation and font of each page, as a reader finds them.
    fn described(path: &VPath) -> Vec<(i64, i64, String)> {
        let document = Document::load(path.as_path()).unwrap();
        document
            .get_pages()
            .into_values()
            .map(|page| {
                let media = page_attribute(&document, page, b"MediaBox").unwrap();
                let media = media.as_array().unwrap();
                assert_eq!(media.len(), 4);
                let rotation = page_attribute(&document, page, b"Rotate").unwrap();
                let resources = page_attribute(&document, page, b"Resources").unwrap();
                let fonts = resources.as_dict().unwrap().get(b"Font").unwrap();
                let font = fonts.as_dict().unwrap().get(b"F1").unwrap();
                let font = document.dereference(font).unwrap().1.as_dict().unwrap();
                let font = font.get(b"BaseFont").unwrap();
                (
                    media[2].as_i64().unwrap(),
                    document.dereference(&rotation).unwrap().1.as_i64().unwrap(),
                    String::from_utf8(font.as_name().unwrap().to_vec()).unwrap(),
                )
            })
            .collect()
    }

    #[test]
    fn merged_and_rotated_pages_keep_what_their_page_tree_said() {
        let folder = tempfile::tempdir().unwrap();
        let sources = ["a.pdf", "b.pdf"].map(|name| VPath::from(folder.path().join(name)));
        write_inheriting(sources[0].as_path(), (595, 842), 0, "Helvetica");
        write_inheriting(sources[1].as_path(), (1000, 200), 90, "Courier");
        let run = |tool, sources: &[VPath]| {
            let options = PdfToolOptions {
                tool,
                page_ranges: String::new(),
                rotation: 90,
                password: String::new(),
            };
            let folder = VPath::from(folder.path());
            run_pdf_tool(&LocalFs, sources, &folder, &options, &CancelToken::new()).unwrap()
        };
        let page = |width, rotation, font: &str| (width, rotation, font.to_owned());

        let merged = run(PdfTool::Merge, &sources);
        assert_eq!(
            described(&merged[0]),
            [
                page(595, 0, "Helvetica"),
                page(595, 0, "Helvetica"),
                page(1000, 90, "Courier"),
                page(1000, 90, "Courier"),
            ]
        );

        let rotated = run(PdfTool::RotatePages, &sources[1..]);
        assert_eq!(
            described(&rotated[0]),
            [page(1000, 180, "Courier"), page(1000, 180, "Courier")]
        );
    }

    #[test]
    fn parses_pdf_page_ranges() {
        assert_eq!(
            parse_page_ranges("1-3,5", 6, false).unwrap(),
            vec![1, 2, 3, 5]
        );
        assert!(parse_page_ranges("7", 6, false).is_err());
    }
}
