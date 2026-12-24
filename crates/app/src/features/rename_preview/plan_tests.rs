use super::*;

fn batch(steps: Vec<Step>) -> Preset {
    Preset {
        keep_extensions: true,
        steps,
    }
}

fn number(template: &str) -> Step {
    Step::Number {
        template: template.into(),
        start: 7,
        padding: 3,
    }
}

fn replace(find: &str, replacement: &str, regex: bool) -> Step {
    Step::Replace {
        find: find.into(),
        replacement: replacement.into(),
        match_case: false,
        regex,
    }
}

#[test]
fn steps_use_previous_output_and_keep_the_original_extension_once() {
    let source = VPath::from("/photos/Äpfel-21.JPG");
    let preset = batch(vec![
        replace("äpfel", "apple", false),
        replace(r"(?P<fruit>\w+)-(\d+)", "$2-${fruit}", true),
        Step::Case {
            mode: CaseMode::Upper,
        },
        Step::AddText {
            prefix: "fresh-".into(),
            suffix: "!".into(),
        },
        number("{n}_{name}_{original}"),
    ]);
    let items = preset.plan(&[source], &Snapshot::default()).unwrap();
    assert_eq!(items[0].1, "007_fresh-21-APPLE!_Äpfel-21.JPG");
}

#[test]
fn literal_replacements_and_template_values_do_not_expand_twice() {
    let preset = batch(vec![
        replace(".", "$1", false),
        number("{{{name}}}-{parent}-{n}"),
    ]);
    let items = preset
        .plan(
            &[VPath::from("/work/{date}/a.{n}.txt")],
            &Snapshot::default(),
        )
        .unwrap();
    assert_eq!(items[0].1, "{a$1{n}}-{date}-007.txt");
}

#[test]
fn metadata_is_cached_by_source_and_numbering_follows_the_preview_order() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("Camera");
    std::fs::create_dir(&dir).unwrap();
    let a = VPath::from(dir.join("a.jpg"));
    let b = VPath::from(dir.join("b.png"));
    std::fs::write(a.as_path(), "abc").unwrap();
    std::fs::write(b.as_path(), "d").unwrap();
    let snapshot = Snapshot::read(&[a.clone(), b.clone()]);
    std::fs::remove_file(b.as_path()).unwrap();
    let mut preset = batch(vec![number(
        "{n}-{parent}-{size}-{date}-{time}-{stem}.{ext}",
    )]);
    preset.keep_extensions = false;
    let items = preset.plan(&[b, a], &snapshot).unwrap();
    let pattern =
        regex::Regex::new(r"^007-Camera-1-\d{4}-\d\d-\d\d-\d\d-\d\d-\d\d-b\.png$").unwrap();
    assert!(pattern.is_match(&items[0].1), "{}", items[0].1);
    assert!(items[1].1.starts_with("008-Camera-3-"));
    assert!(items[1].1.ends_with("-a.jpg"));
}

#[test]
fn dotfiles_and_dotted_directories_are_numbered_as_whole_names() {
    let temp = tempfile::tempdir().unwrap();
    let dir = VPath::from(temp.path().join("folder.d"));
    std::fs::create_dir(dir.as_path()).unwrap();
    let files = [dir, VPath::from(temp.path().join(".env"))];
    let items = batch(vec![number("{name}-{n}")])
        .plan(&files, &Snapshot::read(&files))
        .unwrap();
    assert_eq!(items[0].1, "folder.d-007");
    assert_eq!(items[1].1, ".env-008");
}

#[test]
fn errors_identify_the_bad_step_even_when_later_steps_replace_its_output() {
    let snapshot = Snapshot::default();
    let files = [VPath::from("/project/report.txt")];
    for invalid in [
        number("{oops}"),
        number("one{"),
        number("}"),
        number("{size}"),
        number("{date}"),
        replace("[", "ignored", true),
    ] {
        let preset = batch(vec![number("{name}"), invalid, number("{original}")]);
        assert_eq!(preset.plan(&files, &snapshot).unwrap_err().index, 1);
    }
    let repeat = batch(vec![number("{name}{name}"); 24]);
    assert!(
        repeat
            .plan(&files, &snapshot)
            .unwrap_err()
            .message
            .contains("4096")
    );
}

#[test]
fn conflict_check_uses_final_names_and_the_folder_case_rules() {
    let temp = tempfile::tempdir().unwrap();
    let sources = [
        VPath::from(temp.path().join("A")),
        VPath::from(temp.path().join("a")),
    ];
    let mut snapshot = Snapshot::read(&sources);
    let mut preset = batch(vec![number("temp"), number("{original}-new")]);
    let items = preset.plan(&sources, &snapshot).unwrap();
    assert!(validate(&items, &snapshot).iter().all(Option::is_none));
    for folder in snapshot.folders.values_mut().flatten() {
        folder.folded = Some(HashSet::new());
    }
    assert!(validate(&items, &snapshot).iter().all(Option::is_some));
    preset.steps.push(number("{name}-{n}"));
    let items = preset.plan(&sources, &snapshot).unwrap();
    assert!(validate(&items, &snapshot).iter().all(Option::is_none));
}

#[test]
fn title_case_leaves_the_letters_after_an_apostrophe_alone() {
    let preset = batch(vec![Step::Case {
        mode: CaseMode::Title,
    }]);
    for (name, title) in [
        ("don't STOP me.mp3", "Don't Stop Me.mp3"),
        (
            "we’ll meet_again-2nd time.txt",
            "We’ll Meet_Again-2nd Time.txt",
        ),
        (
            "o'brien's rock'n'roll 'it' girl",
            "O'Brien's Rock'n'Roll 'It' Girl",
        ),
        ("über-äpfel (élan)", "Über-Äpfel (Élan)"),
    ] {
        let source = VPath::from(format!("/work/{name}").as_str());
        let items = preset.plan(&[source], &Snapshot::default()).unwrap();
        assert_eq!(items[0].1, title);
    }
}
