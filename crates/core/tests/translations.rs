#[path = "../catalog.rs"]
mod catalog;

use catalog::{decode, parse};
use std::{collections::BTreeSet, fs, path::Path};

fn literal(input: &str) -> Option<(String, &str)> {
    let body = input.trim_start().strip_prefix('"')?;
    let mut chars = body.char_indices();
    while let Some((i, c)) = chars.next() {
        match c {
            '\\' => {
                chars.next();
            }
            '"' => return Some((decode(&body[..i]).unwrap(), body[i + 1..].trim_start())),
            _ => {}
        }
    }
    panic!("unterminated string")
}

fn collect(dir: &Path, keys: &mut BTreeSet<String>) {
    for file in fs::read_dir(dir).unwrap() {
        let path = file.unwrap().path();
        if path.is_dir() {
            collect(&path, keys);
            continue;
        }
        if path.extension().is_none_or(|ext| ext != "rs") || path.ends_with("lang.rs") {
            continue;
        }
        let source = fs::read_to_string(path).unwrap();
        for marker in ["t!(", "tf!(", "label("] {
            for (at, _) in source.match_indices(marker) {
                let before = &source[..at];
                if before.ends_with(|c: char| c.is_alphanumeric() || c == '_')
                    || before
                        .rsplit('\n')
                        .next()
                        .unwrap()
                        .trim_start()
                        .starts_with("//")
                {
                    continue;
                }
                let args = &source[at + marker.len()..];
                let rest = if let Some((_, rest)) = literal(args) {
                    rest.strip_prefix(',')
                } else {
                    // Some Vietnamese labels are shared constants.
                    args.split_once(',')
                        .filter(|(s, _)| {
                            s.trim().chars().all(|c| c.is_ascii_uppercase() || c == '_')
                        })
                        .map(|(_, rest)| rest)
                };
                let Some((mut key, tail)) = rest.and_then(literal) else {
                    continue;
                };
                if marker == "t!("
                    && let Some((context, _)) = tail.strip_prefix(',').and_then(literal)
                {
                    key.push_str(&format!(" [{context}]"));
                }
                if !key.is_empty() {
                    keys.insert(key);
                }
            }
        }
    }
}

fn template() -> BTreeSet<String> {
    let mut keys = BTreeSet::new();
    for name in ["core", "app", "platform", "setup", "ui", "clean"] {
        collect(&Path::new("..").join(name).join("src"), &mut keys);
    }
    for page in pilune_core::windows_pages::PAGES {
        keys.insert(page.en.to_owned());
    }
    keys
}

fn validate(input: &str, keys: &BTreeSet<String>) -> Result<(), String> {
    for key in parse(input)?.1.keys() {
        if !keys.contains(key) {
            return Err(format!("unused key {key:?}"));
        }
    }
    Ok(())
}

#[test]
fn translations() {
    let keys = template();
    for (index, &(code, name)) in pilune_core::lang::LANGUAGES.iter().enumerate() {
        let config =
            pilune_core::config::parse(&format!("[appearance]\nlanguage = {code:?}")).unwrap();
        pilune_core::lang::select(config.appearance.language, || unreachable!());
        assert_eq!(pilune_core::lang::active() as usize, index + 2);
        let input = fs::read_to_string(format!("languages/{code}.tsv")).unwrap();
        validate(&input, &keys).unwrap_or_else(|err| panic!("{code}: {err}"));
        let (native, entries) = parse(&input).unwrap();
        assert_eq!(native, name);
        let expected = |key: &'static str| {
            entries
                .get(key)
                .map(String::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(key)
        };
        assert_eq!(pilune_core::t!("Đang tải", "Loading"), expected("Loading"));
        assert_eq!(
            pilune_core::widget::find("clipboard").unwrap().name,
            expected("Clipboard")
        );
        let name = "A";
        assert_eq!(
            pilune_core::tf!("Đã nối {name}", "Connected to {name}"),
            expected("Connected to {name}").replace("{name}", name)
        );
    }
    if let Some(path) = std::env::var_os("PILUNE_TEMPLATE") {
        let mut output = String::from("Native name\n");
        for key in &keys {
            let escaped = format!("{key:?}");
            output.push_str(&escaped[1..escaped.len() - 1]);
            output.push_str("\t\n");
        }
        assert_eq!(
            parse(&output)
                .unwrap()
                .1
                .into_keys()
                .collect::<BTreeSet<_>>(),
            keys
        );
        fs::write(path, output).unwrap();
    }
    println!("{} unique keys", keys.len());
}

#[test]
fn rejects_bad_catalogs() {
    let keys = BTreeSet::from(["{name} {:.1}".into()]);
    for value in [
        "{name}",
        "{name} {:.1} {}",
        "{other} {:.1}",
        "{name} {:.2}",
        "{name} {",
    ] {
        assert!(validate(&format!("Test\n{{name}} {{:.1}}\t{value}"), &keys).is_err());
    }
    assert!(validate("Test\n{name} {:.1}\t{0:.1} {name}", &keys).is_ok());
    assert!(validate("Test\n{name} {:.1}\t\n{name} {:.1}\t", &keys).is_err());
    assert!(validate("Test\nUnused\t", &keys).is_err());
}
