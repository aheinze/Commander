//! Shorter names for items whose own name leaves no room for an addition.
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::Path;

/// The longest name Linux passes to a filesystem, in bytes.
pub(crate) const LONGEST_NAME: usize = 255;
/// The longest name eCryptfs home folders take, the lowest limit in use.
pub(crate) const LONGEST_ENCRYPTED_NAME: usize = 143;

/// The start of `name` in at most `limit` bytes, without a broken last character.
pub(crate) fn shortened(name: &OsStr, limit: usize) -> OsString {
    if name.len() <= limit {
        return name.to_owned();
    }
    let end = name.to_str().map_or(limit, |text| {
        (0..=limit)
            .rev()
            .find(|end| text.is_char_boundary(*end))
            .unwrap_or(0)
    });
    OsString::from_vec(name.as_bytes()[..end].to_vec())
}

/// `name` with `addition` before its extension, in at most `limit` bytes.
pub(crate) fn extended(name: &OsStr, addition: &str, limit: usize) -> OsString {
    let path = Path::new(name);
    let whole = name.len() + addition.len();
    // Beyond a few letters it is the end of a sentence, not a file type.
    let extension = path
        .extension()
        .filter(|extension| whole <= limit || extension.len() <= 32);
    let stem = match extension {
        Some(_) => path.file_stem().unwrap_or_default(),
        None => name,
    };
    let ending = addition.len() + extension.map_or(0, |extension| extension.len() + 1);
    let mut result = shortened(stem, limit.saturating_sub(ending));
    result.push(addition);
    if let Some(extension) = extension {
        result.push(".");
        result.push(extension);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_names_are_cut_between_characters() {
        let name = OsString::from("я".repeat(113));
        assert_eq!(shortened(&name, 226), name);
        assert_eq!(shortened(&name, 225), OsString::from("я".repeat(112)));
        let bytes = OsString::from_vec(vec![0xff; 200]);
        assert_eq!(shortened(&bytes, 143).len(), 143);
    }

    #[test]
    fn additions_keep_the_extension_and_the_limit() {
        assert_eq!(extended(OsStr::new("a.tar"), " (2)", 255), "a (2).tar");
        assert_eq!(extended(OsStr::new(".hidden"), " (2)", 255), ".hidden (2)");
        let long = format!("{}.txt", "名".repeat(83));
        let renamed = extended(OsStr::new(&long), " (2)", 255);
        assert!(renamed.len() <= 255);
        assert!(renamed.to_str().unwrap().ends_with("名 (2).txt"));
        let sentence = format!("Yes. {}", "no ".repeat(83));
        let renamed = extended(OsStr::new(&sentence), " (2)", 255);
        assert_eq!(renamed.len(), 255);
        assert!(renamed.to_str().unwrap().starts_with("Yes. no "));
    }
}
