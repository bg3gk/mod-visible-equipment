//! Resolve labels from the active GateKit client, including translation packs.
use crate::settings::Mode;

#[derive(Clone, Copy)]
pub struct Labels {
    #[cfg(test)]
    catalog: &'static gatekit_i18n::Catalog,
}

pub fn labels() -> Labels {
    #[cfg(not(test))]
    return Labels {};
    #[cfg(test)]
    LANGUAGES[0]
}

impl Labels {
    pub fn text(self, key: &str) -> String {
        #[cfg(not(test))]
        return crate::host::text(key).unwrap_or_default();
        #[cfg(test)]
        self.catalog.text(OWNER, key)
    }

    pub fn format<const N: usize>(self, key: &str, args: [(&str, &str); N]) -> String {
        #[cfg(not(test))]
        return crate::host::format(key, args).unwrap_or_default();
        #[cfg(test)]
        self.catalog
            .format(OWNER, key, &args.into_iter().collect::<serde_json::Value>())
    }

    pub fn mode(self, mode: Mode) -> String {
        self.text(match mode {
            Mode::Visible => "inventory.visibility.always",
            Mode::ActiveSet => "inventory.visibility.current",
            Mode::CinematicsHidden => "inventory.visibility.dialogues",
            Mode::Hidden => "inventory.visibility.hidden",
        })
    }

    pub fn slot(self, slot: usize) -> String {
        self.text(match slot {
            0 => "inventory.melee.main",
            1 => "inventory.melee.off",
            2 => "inventory.ranged.main",
            3 => "inventory.ranged.off",
            _ => unreachable!("unknown weapon slot"),
        })
    }

    pub fn toggle(self, enabled: bool) -> String {
        self.text(if enabled {
            "settings.on"
        } else {
            "settings.off"
        })
    }

    pub fn line(self, label: &str, value: &str) -> String {
        self.format("settings.line", [("label", label), ("value", value)])
    }
}

#[cfg(test)]
const OWNER: &str = "gwynerva/visible-equipment";

#[cfg(test)]
pub static LANGUAGES: std::sync::LazyLock<Vec<Labels>> = std::sync::LazyLock::new(|| {
    use gatekit_i18n::{BG3_LANGUAGES, Catalog};
    static CATALOGS: std::sync::LazyLock<Vec<Catalog>> = std::sync::LazyLock::new(|| {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("package/Locales");
        BG3_LANGUAGES
            .iter()
            .map(|&(_, tag)| Catalog::load(tag, [(OWNER, root.as_path())]).unwrap())
            .collect()
    });
    CATALOGS.iter().map(|catalog| Labels { catalog }).collect()
});

#[cfg(test)]
mod tests {
    use super::*;
    use gatekit_i18n::{BG3_LANGUAGES, Catalog, Source};
    use std::{fs, path::Path};

    #[test]
    fn all_game_languages_are_complete_before_fallback() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("package/Locales");
        let read = |tag| {
            let src = fs::read_to_string(dir.join(format!("{tag}.json"))).unwrap();
            Source::parse(&src).unwrap()
        };
        let master = read("en");
        assert_eq!(LANGUAGES.len(), 15);
        for ((_, tag), labels) in BG3_LANGUAGES.into_iter().zip(LANGUAGES.iter()) {
            let local = read(tag);
            assert_eq!(
                master.keys().collect::<Vec<_>>(),
                local.keys().collect::<Vec<_>>(),
                "{tag}"
            );
            for path in master.keys() {
                assert_eq!(
                    master.parameters(path),
                    local.parameters(path),
                    "{tag}/{path}"
                );
                if let Some(text) = local.literal(path) {
                    assert!(
                        !text.trim().is_empty() && !text.contains('\0'),
                        "{tag}/{path}"
                    );
                }
            }
            assert_eq!(labels.catalog.locale(), tag);
            for field in ["mod.title", "mod.description"] {
                assert_eq!(local.literal(field), Some(labels.text(field).as_str()));
            }
            assert!(
                labels
                    .format("installed.shortcutUnavailable", [("key", "Shift+F11")])
                    .contains("Shift+F11")
            );
            assert_eq!(
                labels.format(
                    "inventory.inherited",
                    [("slot", "a"), ("origin", "b"), ("value", "c")]
                ),
                "a · b · c"
            );
            assert!(labels.catalog.warnings().is_empty(), "{tag}");
        }
    }

    #[test]
    fn translation_packages_are_partial_and_ordered() {
        let files = Path::new(env!("CARGO_MANIFEST_DIR"));
        let dir = files.join("package/Locales");
        let translation = r#"{"overrides":{"gwynerva/visible-equipment":{"belt":{"title":"Снаряжение на поясе"}}}}"#;
        let mut translated = Catalog::load("ru", [(OWNER, dir.as_path())]).unwrap();
        translated
            .add("example/translation", "ru", translation)
            .unwrap();
        let mut original = Catalog::new("ru");
        original
            .add("example/translation", "ru", translation)
            .unwrap();
        original.add_dir(OWNER, &dir).unwrap();
        assert_eq!(translated.text(OWNER, "belt.title"), "Снаряжение на поясе");
        assert_eq!(
            original.text(OWNER, "belt.title"),
            "Показывать расходники на поясе"
        );
        assert_eq!(
            translated.text(OWNER, "mod.description"),
            original.text(OWNER, "mod.description")
        );
        assert!(translated.diagnostics().is_empty());
    }
}
