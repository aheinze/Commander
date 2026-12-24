//! Compiles the translations in `po` into the program.
use std::{collections::BTreeMap, env, fmt::Write as _, fs, path::PathBuf};

#[allow(dead_code)]
#[path = "src/i18n/po.rs"]
mod po;

fn main() {
    let folder = PathBuf::from("../../po");
    println!("cargo:rerun-if-changed={}", folder.display());
    let mut files: Vec<_> = fs::read_dir(&folder)
        .expect("the po folder holds the translations")
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|path| path.extension().is_some_and(|extension| extension == "po"))
        .collect();
    files.sort();
    let mut code = String::from("static LANGUAGES: &[Language] = &[\n");
    for path in files {
        println!("cargo:rerun-if-changed={}", path.display());
        let text = fs::read_to_string(&path).expect("translations are UTF-8");
        let messages =
            po::parse(&text).unwrap_or_else(|error| panic!("{}, {error}", path.display()));
        let field = |name| {
            po::header(&messages, name)
                .unwrap_or_else(|| panic!("{} has no {name} header", path.display()))
        };
        let (_, plural) = po::plural_rule(&messages)
            .unwrap_or_else(|| panic!("{} has no Plural-Forms header", path.display()));
        writeln!(
            code,
            "Language {{ code: {:?}, name: {:?}, plural: {plural:?}, messages: &[",
            field("Language"),
            field("X-Language-Name"),
        )
        .unwrap();
        let translated: BTreeMap<_, _> = messages
            .iter()
            .filter(|message| !message.id.is_empty() && message.is_translated())
            .map(|message| (message.key(), &message.translations))
            .collect();
        for (key, translations) in translated {
            writeln!(code, "({key:?}, &{translations:?}),").unwrap();
        }
        code.push_str("] },\n");
    }
    code.push_str("];\n");
    let output = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo sets OUT_DIR"));
    fs::write(output.join("languages.rs"), code).expect("write the compiled translations");
}
