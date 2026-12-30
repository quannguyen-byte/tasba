mod catalog;

use catalog::{Entries, parse};
use std::{collections::BTreeMap, env, fs, path::PathBuf};

fn main() {
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=catalog.rs");
    println!("cargo:rerun-if-changed=languages");
    let mut languages = BTreeMap::new();
    for file in fs::read_dir("languages").unwrap() {
        let path = file.unwrap().path();
        if path.extension().is_none_or(|ext| ext != "tsv") {
            continue;
        }
        let code = path.file_stem().unwrap().to_str().unwrap();
        assert!(
            !matches!(code, "vi" | "en" | "auto")
                && code.bytes().all(|b| b.is_ascii_lowercase() || b == b'-')
        );
        let input = fs::read_to_string(&path).unwrap();
        let (name, mut entries) = parse(&input).unwrap_or_else(|e| panic!("{code}: {e}"));
        entries.retain(|_, value| !value.is_empty());
        languages.insert(code.to_owned(), (name.to_owned(), entries));
    }
    assert!(languages.len() < 253);
    let mut source = String::from("pub static LANGUAGES: &[(&str, &str)] = &[");
    for (code, (name, _)) in &languages {
        source.push_str(&format!("({code:?},{name:?}),"));
    }
    source.push_str("];\n");
    let mut tables = String::new();
    let mut formats: BTreeMap<&str, String> = BTreeMap::new();
    let pseudo = Entries::from([
        ("Loading".into(), "Ŀöáđïñğáéí".into()),
        ("Loading [cargo]".into(), "Çáŕğöáéíöü".into()),
        ("Clipboard".into(), "Çļïþƀöáŕđáéíó".into()),
        ("{name}: {:.1}".into(), "Ļöñğ {0:.1} · {name}".into()),
    ]);
    for (index, entries) in languages
        .values()
        .enumerate()
        .map(|(i, (_, e))| (i + 2, e))
        .chain([(255, &pseudo)])
    {
        let gate = if index == 255 { "#[cfg(test)]" } else { "" };
        let pairs: Vec<_> = entries.iter().collect();
        source.push_str(&format!(
            "{gate} const TEXT_{index}: &[(&str,&str)] = &{pairs:?};\n"
        ));
        tables.push_str(&format!(
            "{gate} {{ const fn $label(_: &'static str, en: &'static str) -> &'static str {{
            $crate::lang::table_text({index}, en) }} &$items }},"
        ));
        for (n, (key, value)) in entries
            .iter()
            .enumerate()
            .filter(|(_, (k, _))| k.contains('{'))
        {
            // include! keeps implicit format captures in the calling scope.
            let path = out.join(format!("format_{index}_{n}.rs"));
            let arms = formats.entry(key).or_default();
            fs::write(&path, format!("translated!({value:?})")).unwrap();
            arms.push_str(&format!("{gate} {index} => include!({path:?}),"));
        }
    }
    source.push_str(
        "const fn texts(index: u8) -> &'static [(&'static str,&'static str)] {match index {",
    );
    for i in 2..languages.len() + 2 {
        source.push_str(&format!("{i} => TEXT_{i},"));
    }
    source.push_str("#[cfg(test)] 255 => TEXT_255, _ => &[] }}\n");
    source.push_str(&format!(
        "macro_rules! extra_tables {{ ($label:ident, $items:expr) => {{ [{tables}] }}; }}
        pub(crate) use extra_tables;\n"
    ));
    source.push_str("#[macro_export] macro_rules! translated_format {\n");
    for (key, arms) in formats {
        source.push_str(&format!("({key:?}, $index:expr, $fallback:expr) => {{ match $index {{ {arms} _ => $fallback }} }};\n"));
    }
    source.push_str(
        "($_:tt, $index:expr, $fallback:expr) => { $fallback }; }\npub use translated_format;\n",
    );
    fs::write(out.join("languages.rs"), source).unwrap();
}
