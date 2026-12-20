//! Compare complete translations, including rendered values at plural boundaries.
use gatekit_i18n::{BG3_LANGUAGES, Catalog, Source, locale_files};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs, path::Path};

fn check(owner: &str, dir: &Path, tags: &[&str]) {
    let files = locale_files(dir).unwrap();
    let en = Source::parse_for_language("en", &fs::read_to_string(&files["en"]).unwrap()).unwrap();
    let keys = en.keys().collect::<Vec<_>>();
    assert!(!keys.is_empty());
    for &locale in tags {
        let file = fs::read_to_string(&files[locale]).unwrap();
        let translated = Source::parse_for_language(locale, &file).unwrap();
        translated.validate_translation(&en).unwrap();
        assert_eq!(translated.keys().collect::<Vec<_>>(), keys, "{locale}");
        let catalog = Catalog::load(locale, [(owner, dir)]).unwrap();
        assert_eq!(catalog.diagnostics(), Vec::<String>::new(), "{locale}");
        let mut values = BTreeMap::new();
        for &key in &keys {
            let names = translated.parameters(key).unwrap();
            assert_eq!(Some(names), en.parameters(key), "{locale} {key}");
            let mut args = json!({});
            for name in names {
                args[name] = Value::String(format!("<{name}>"));
            }
            let mut rendered = Vec::new();
            let samples = if names.contains("count") {
                &[0, 1, 2, 5, 11, 21, 24, 101, 9_007_199_254_740_993, u64::MAX][..]
            } else {
                &[0][..]
            };
            for &n in samples {
                if names.contains("count") {
                    args["count"] = json!(n);
                }
                rendered.push(catalog.try_format(owner, key, &args).unwrap());
            }
            values.insert(key, (names, translated.literal(key), rendered));
        }
        assert!(catalog.warnings().is_empty());
        let digest = Sha256::digest(serde_json::to_vec(&values).unwrap());
        println!("{owner} {locale} {} keys {digest:x}", values.len());
    }
}

#[test]
fn visible_equipment() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../package/Locales");
    check(
        "gwynerva/visible-equipment",
        &dir,
        &BG3_LANGUAGES.map(|(_, tag)| tag),
    );
}
