//! Belt policy is evaluated on root template UUIDs. A package never mutates
//! another package's files or the underlying item.
use crate::{
    engine::profile::{self, Source},
    settings::uuid,
};
use glam::{EulerRot, Quat};
use serde::Deserialize;
use std::{
    cmp::Reverse,
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, RwLock},
};

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    #[default]
    Consumable,
    Scroll,
    Potion,
    Poison,
    Grenade,
    Book,
    Gem,
    Coin,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Visibility {
    Auto,
    #[serde(untagged)]
    Explicit(bool),
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    template: String,
    #[serde(default)]
    show: Option<Visibility>,
    #[serde(default)]
    rotation: Option<[f32; 3]>,
    #[serde(default)]
    scale: Option<f32>,
    #[serde(default)]
    effect: Option<String>,
    #[serde(default)]
    revision: Option<u32>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Package {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    revision: u32,
    rules: Vec<toml::Value>,
}

#[derive(Default, Clone, PartialEq, Debug)]
pub(super) struct Rule {
    pub show: Option<bool>,
    pub rotation: Quat,
    pub scale: Option<f32>,
    pub effect: Option<String>,
}
// Compare only declarations of the same property. An omitted field has
// no priority, whereas an explicit reset must still win against lower layers.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Priority {
    personal: bool,
    revision: u32,
    id: Reverse<Arc<str>>,
    file: Reverse<Arc<str>>,
}
#[derive(Default)]
struct Resolved {
    rule: Rule,
    show: Option<Priority>,
    rotation: Option<Priority>,
    scale: Option<Priority>,
    effect: Option<Priority>,
}
#[derive(Default)]
pub(super) struct Rules {
    entries: HashMap<String, Resolved>,
    home: Option<Arc<Path>>,
}

impl Rules {
    fn load(home: Option<Arc<Path>>, packages: impl IntoIterator<Item = PathBuf>) -> Self {
        let mut rules = Self {
            home: home.clone(),
            ..Self::default()
        };
        if let Some(home) = home {
            for directory in packages {
                rules.read(&directory, Source::Package);
            }
            rules.read(&home.join("BeltRules"), Source::Personal);
        }
        rules
    }

    pub fn get(&self, template: &str) -> Rule {
        self.entries
            .get(template)
            .map(|p| p.rule.clone())
            .unwrap_or_default()
    }
    fn parse(&mut self, source: &str, file: &str, user: bool) -> Result<(), String> {
        let log = |text| crate::profile::log_selected(self.home.as_ref(), text);
        let source = source.trim_start_matches('\u{feff}');
        let mut value = toml::from_str::<toml::Value>(source).map_err(|e| e.to_string())?;
        let package = if value.get("template").is_some() {
            let id = value
                .as_table_mut()
                .and_then(|t| t.remove("id"))
                .map(|v| v.try_into::<String>())
                .transpose()
                .map_err(|e| e.to_string())?;
            Package {
                id,
                revision: 0,
                rules: vec![value],
            }
        } else {
            value.try_into::<Package>().map_err(|e| e.to_string())?
        };
        let id = package.id.as_deref().unwrap_or(file).trim().to_lowercase();
        if id.is_empty() || id.len() > 128 || id.contains('\0') || package.rules.len() > 4096 {
            return Err("Invalid package id or count".into());
        }
        let mut skipped = 0;
        let count = package.rules.len();
        let id = Reverse(Arc::<str>::from(id));
        let filename = Reverse(Arc::<str>::from(file));
        let mut conflicts = 0;
        for (index, raw) in package.rules.into_iter().enumerate() {
            let r = match raw.try_into::<Entry>() {
                Ok(r) => r,
                Err(error) => {
                    if skipped < 4 && !cfg!(test) {
                        log(format!("Belt rules {file}, entry {}: {error}", index + 1));
                    }
                    skipped += 1;
                    continue;
                }
            };
            let angles = r.rotation.unwrap_or_default();
            if !uuid(&r.template)
                || angles.iter().any(|d| !d.is_finite())
                || r.scale
                    .is_some_and(|s| !s.is_finite() || !(0.05..=10.).contains(&s))
                || r.effect.as_ref().is_some_and(|s| {
                    s.is_empty()
                        || s.len() > 192
                        || !s
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || b"_-.".contains(&c))
                })
            {
                if skipped < 4 && !cfg!(test) {
                    log(format!(
                        "Belt rules {file}, entry {}: invalid template, scale, rotation or effect",
                        index + 1
                    ));
                }
                skipped += 1;
                continue;
            }
            let rank = Priority {
                personal: user,
                revision: r.revision.unwrap_or(package.revision),
                id: id.clone(),
                file: filename.clone(),
            };
            let root = r.template.to_ascii_lowercase();
            let entry = self.entries.entry(root.clone()).or_default();
            let mut wins = |owner: &mut Option<Priority>, field: &str| {
                if let Some(previous) = owner {
                    let replace = rank > *previous;
                    conflicts += 1;
                    if conflicts <= 8 && !cfg!(test) {
                        let winner = if replace { &rank } else { &*previous };
                        let layer = if winner.personal { "profile" } else { "add-on" };
                        log(format!(
                            "Belt rules {root} {field}: {} vs {file}, using {layer} {} (revision {})",
                            previous.file.0, winner.file.0, winner.revision
                        ));
                    }
                    if !replace {
                        return false;
                    }
                }
                *owner = Some(rank.clone());
                true
            };
            if let Some(value) = r.show
                && wins(&mut entry.show, "show")
            {
                entry.rule.show = match value {
                    Visibility::Explicit(value) => Some(value),
                    Visibility::Auto => None,
                };
            }
            if r.rotation.is_some() && wins(&mut entry.rotation, "rotation") {
                let [x, y, z] = angles.map(|v| v.rem_euclid(360.).to_radians());
                entry.rule.rotation = Quat::from_euler(EulerRot::XYZ, x, y, z);
            }
            if r.scale.is_some() && wins(&mut entry.scale, "scale") {
                entry.rule.scale = r.scale;
            }
            if r.effect.is_some() && wins(&mut entry.effect, "effect") {
                entry.rule.effect = r.effect;
            }
        }
        if conflicts > 8 && !cfg!(test) {
            log(format!(
                "Belt rules {file}: {conflicts} overlapping fields (first 8 shown)"
            ));
        }
        if skipped == count {
            return Err("No valid entries".into());
        }
        if skipped > 0 && !cfg!(test) {
            log(format!(
                "Belt rules {file}: skipped {skipped}/{count} invalid entries"
            ))
        }
        Ok(())
    }
    fn read(&mut self, dir: &Path, source: Source) {
        if !crate::profile::directory(dir) {
            return;
        }
        let Ok(list) = fs::read_dir(dir) else { return };
        let mut paths: Vec<_> = list
            .flatten()
            .map(|f| f.path())
            .filter(|p| {
                p.extension()
                    .and_then(|x| x.to_str())
                    .is_some_and(|x| x.eq_ignore_ascii_case("toml"))
            })
            .collect();
        paths.sort();
        for path in paths {
            let name = path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_lowercase();
            let result = profile::text(&path, source)
                .map_err(|e| e.to_string())
                .and_then(|text| self.parse(&text, &name, source == Source::Personal));
            if let Err(message) = result {
                crate::profile::log_selected(
                    self.home.as_ref(),
                    format!("Belt rules {name}: {message}"),
                )
            }
        }
    }
}
static RULES: LazyLock<RwLock<Arc<Rules>>> = LazyLock::new(RwLock::default);

pub(super) fn snapshot() -> Arc<Rules> {
    RULES.read().unwrap_or_else(|e| e.into_inner()).clone()
}

pub(crate) fn reload_rules() {
    let home = crate::profile::home();
    let rules = Rules::load(home.clone(), (0..).map_while(crate::host::belt_rules));
    if !rules.entries.is_empty() {
        crate::profile::log_selected(
            home.as_ref(),
            format!("Loaded {} belt rules", rules.entries.len()),
        )
    }
    let rules = Arc::new(rules);
    crate::profile::if_selected(home.as_ref(), || {
        *RULES.write().unwrap_or_else(|e| e.into_inner()) = rules;
    });
}

pub(super) struct Item<'a> {
    pub template: &'a str,
    pub instance: &'a str,
    pub grams: i32,
    pub parents: &'a [String],
    pub object: bool,
    pub usage: u8,
    pub stat: &'a str,
}
impl Item<'_> {
    pub fn classify(&self, show: Option<bool>) -> Option<Kind> {
        use Kind::*;
        if show == Some(false)
            || !uuid(self.template)
            || !uuid(self.instance)
            || self.stat.is_empty()
            || self.template == "e9271adf-525d-4ac9-9a94-fe2ae02fd772"
            || self.stat == "GLO_CursedIronFlask_Empty"
        {
            return None;
        }
        let force = show == Some(true);
        if !force && !(0..=2000).contains(&self.grams) {
            return None;
        }
        for row in include_str!("../../assets/profiles/story_items.csv")
            .lines()
            .skip(1)
        {
            let mut cells = row.split(',');
            if cells.next() != Some(self.template) {
                continue;
            }
            let kind = match cells.next()? {
                "Coin" => Coin,
                "Book" => Book,
                "Gem" => Gem,
                "Grenade" => Grenade,
                "Poison" => Poison,
                _ => Consumable,
            };
            let required = cells.next()?;
            let stat = cells.next()?;
            if !stat.is_empty() && self.stat != stat {
                continue;
            }
            return (required.is_empty() || self.instance == required).then_some(kind);
        }
        if !force && (!self.object || self.usage == 3) {
            return None;
        }
        for key in std::iter::once(self.stat).chain(self.parents.iter().map(String::as_str)) {
            match key {
                "_Wand" | "CONS_FOOD_Fruit_Goodberry" => return force.then_some(Consumable),
                "_MagicScroll" => return Some(Scroll),
                "_Potion" => return Some(Potion),
                "_Poison" => return Some(Poison),
                "_Grenade" => return Some(Grenade),
                _ => {}
            }
        }
        match self.usage {
            2 => Some(Grenade),
            4 => Some(Scroll),
            5 => Some(Potion),
            _ => force.then_some(Consumable),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    const ID: &str = "d47006e9-8a51-453d-b200-9e0d42e9bbab";

    #[test]
    fn personal_files_are_scoped_to_the_selected_package_home() {
        let root = std::env::current_exe()
            .unwrap()
            .parent()
            .unwrap()
            .join(format!("VE-rule-scope-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let a = root.join("A");
        let b = root.join("B");
        let package = root.join("package");
        for home in [&a, &b, &package] {
            fs::create_dir(home).unwrap();
            fs::create_dir(home.join("BeltRules")).unwrap();
        }
        let file = |home: &Path| home.join("BeltRules/rule.toml");
        fs::write(file(&a), format!("template='{ID}'\nscale=1.25")).unwrap();
        fs::write(file(&b), format!("template='{ID}'\nshow='auto'")).unwrap();
        fs::write(
            file(&package),
            format!("template='{ID}'\nrevision=42\nscale=1.5\nshow=false"),
        )
        .unwrap();
        let read =
            |home: &Path| Rules::load(Some(Arc::from(home)), [package.join("BeltRules")]).get(ID);
        let first = read(&a);
        assert_eq!((first.scale, first.show), (Some(1.25), Some(false)));
        let second = read(&b);
        assert_eq!((second.scale, second.show), (Some(1.5), None));
        assert_eq!(read(&a), first);
        assert!(
            Rules::load(None, [package.join("BeltRules")])
                .entries
                .is_empty()
        );
        assert_eq!(
            Rules::load(Some(Arc::from(a.as_path())), []).get(ID).show,
            None
        );
        for home in [&a, &b, &package] {
            fs::remove_file(file(home)).unwrap();
            fs::remove_dir(home.join("BeltRules")).unwrap();
            fs::remove_dir(home).unwrap();
        }
        fs::remove_dir(root).unwrap();
    }

    #[test]
    fn only_package_rules_can_share_a_file() {
        let root = std::env::current_exe()
            .unwrap()
            .parent()
            .unwrap()
            .join(format!("VE-rules-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let path = root.join("rule.toml");
        let shared = root.join("other.bin");
        fs::write(&path, format!("template='{ID}'\nshow=true")).unwrap();
        fs::hard_link(&path, &shared).unwrap();
        let mut package = Rules::default();
        package.read(&root, Source::Package);
        assert_eq!(package.get(ID).show, Some(true));
        let mut personal = Rules::default();
        personal.read(&root, Source::Personal);
        assert!(personal.entries.is_empty());
        fs::remove_file(&shared).unwrap();
        personal.read(&root, Source::Personal);
        assert_eq!(personal.get(ID).show, Some(true));
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(1024 * 1024 + 1)
            .unwrap();
        assert!(profile::text(&path, Source::Personal).is_err());
        assert!(profile::text(&path, Source::Package).is_err());
        fs::remove_file(path).unwrap();
        fs::remove_dir(root).unwrap();
    }
    #[test]
    fn stable_and_user_precedence() {
        let mut rules = Rules::default();
        for (file, rev, show) in [("b", 2, true), ("a", 2, false), ("c", 1, true)] {
            rules
                .parse(
                    &format!("revision={rev}\n[[rules]]\ntemplate='{ID}'\nshow={show}"),
                    file,
                    false,
                )
                .unwrap();
        }
        assert_eq!(rules.get(ID).show, Some(false));
        rules
            .parse(
                &format!("template='{ID}'\nshow=true\nrotation=[0,90,0]\nscale=1.5"),
                "user",
                true,
            )
            .unwrap();
        assert_eq!(rules.get(ID).show, Some(true));
        assert!(
            rules
                .parse(&format!("template='{ID}'\nscale=nan"), "other", true)
                .is_err()
        );
    }
    #[test]
    fn independent_fields_are_order_invariant() {
        let addon = include_str!("../../examples/belt/BeltRules/example.potions.toml");
        let profile = format!("template='{ID}'\nscale=1.3");
        let lower = format!("template='{ID}'\nshow=false\neffect='none'");
        for order in [[0, 1, 2], [2, 1, 0], [1, 0, 2]] {
            let mut rules = Rules::default();
            for i in order {
                let (file, data, user) = [
                    ("addon", addon, false),
                    ("profile", profile.as_str(), true),
                    ("lower", lower.as_str(), false),
                ][i];
                rules.parse(data, file, user).unwrap();
            }
            let resolved = rules.get(ID);
            assert_eq!(resolved.scale, Some(1.3));
            assert_eq!(resolved.show, Some(false));
            assert_eq!(resolved.effect.as_deref(), Some("Abjuration"));
            assert!(
                resolved
                    .rotation
                    .abs_diff_eq(Quat::from_rotation_y(12f32.to_radians()), 1e-6)
            );
            rules.parse(&format!("template='{ID}'\nrevision=1\nrotation=[0,0,0]\nscale=1\nshow='auto'\neffect='auto'"),"reset",true).unwrap();
            let resolved = rules.get(ID);
            assert_eq!(resolved.rotation, Quat::IDENTITY);
            assert_eq!(resolved.scale, Some(1.0));
            assert_eq!(resolved.show, None);
            assert_eq!(resolved.effect.as_deref(), Some("auto"));
            assert!(
                rules
                    .parse(&format!("template='{ID}'\nshow='no'\nscale=3"), "bad", true)
                    .is_err()
            );
            assert_eq!(rules.get(ID), resolved);
        }
    }
    #[test]
    fn revisions_and_explicit_resets_compete_separately_for_each_field() {
        let extra = "c1c3e4fb-d68c-4e10-afdc-d4550238d50e";
        let packages = [
            (
                "a.toml",
                false,
                format!(
                    "id='z'\nrevision=4294967295\n[[rules]]\ntemplate='{ID}'\nshow=false\nscale=2\nrotation=[0,30,0]\neffect='none'\n[[rules]]\ntemplate='{extra}'\nscale=2"
                ),
            ),
            (
                "b.toml",
                false,
                format!(
                    "id=' A '\nrevision=4294967295\n[[rules]]\ntemplate='{}'\nrotation=[0,60,0]\neffect='Evocation'\n[[rules]]\ntemplate='{extra}'\nrevision=0\nscale=1",
                    ID.to_ascii_uppercase()
                ),
            ),
            (
                "a.toml",
                false,
                format!(
                    "id='a'\nrevision=4294967295\n[[rules]]\ntemplate='{ID}'\neffect='auto'\n[[rules]]\ntemplate='{ID}'\neffect='Abjuration'"
                ),
            ),
            (
                "personal.toml",
                true,
                format!("template='{ID}'\nshow='auto'\nscale=1"),
            ),
        ];
        for order in [[0, 1, 2, 3], [3, 2, 1, 0], [1, 3, 0, 2]] {
            let mut rules = Rules::default();
            for i in order {
                let (file, personal, source) = &packages[i];
                rules.parse(source, file, *personal).unwrap();
            }
            let resolved = rules.get(ID);
            assert_eq!(resolved.show, None);
            assert_eq!(resolved.scale, Some(1.));
            assert_eq!(resolved.effect.as_deref(), Some("auto"));
            assert!(
                resolved
                    .rotation
                    .abs_diff_eq(Quat::from_rotation_y(60f32.to_radians()), 1e-6)
            );
            assert_eq!(rules.get(extra).scale, Some(2.));
        }
    }

    #[test]
    fn equal_revision_uses_id_then_filename_per_field() {
        let mut rules = Rules::default();
        for (id, file, value) in [("b", "a", 1), ("a", "b", 2), ("a", "a", 3), ("a", "c", 4)] {
            rules
                .parse(
                    &format!("id='{id}'\ntemplate='{ID}'\nscale={value}"),
                    file,
                    false,
                )
                .unwrap();
        }
        assert_eq!(rules.get(ID).scale, Some(3.0));
    }
    #[test]
    fn broken_entry_preserves_valid_siblings() {
        let mut rules = Rules::default();
        let data = format!(
            "id='a'\nrevision=3\n[[rules]]\ntemplate='{ID}'\nscale=nan\n[[rules]]\ntemplate='{ID}'\nshow='x'\n[[rules]]\ntemplate='{ID}'\nscale=2\n[[rules]]\ntemplate='{ID}'\nscale=3\n"
        );
        rules.parse(&data, "z", false).unwrap();
        rules
            .parse(
                &format!("id='b'\nrevision=3\ntemplate='{ID}'\nscale=1"),
                "a",
                false,
            )
            .unwrap();
        assert_eq!(rules.get(ID).scale, Some(2.0));
        rules
            .parse(
                &format!("id='b'\nrevision=4\ntemplate='{ID}'\nscale=1"),
                "a",
                false,
            )
            .unwrap();
        assert_eq!(rules.get(ID).scale, Some(1.0));
    }
    #[test]
    fn story_and_amp_items() {
        let mut count = 0;
        for line in include_str!("../../assets/profiles/story_items.csv")
            .lines()
            .skip(1)
        {
            let f: Vec<_> = line.split(',').collect();
            let r = Item {
                template: f[0],
                instance: if f[2].is_empty() { ID } else { f[2] },
                stat: if f[3].is_empty() { "Story" } else { f[3] },
                grams: 10,
                parents: &[],
                object: false,
                usage: 0,
            };
            assert_eq!(format!("{:?}", r.classify(None).unwrap()), f[1]);
            if !f[2].is_empty() {
                assert!(Item { instance: ID, ..r }.classify(Some(true)).is_none());
            }
            count += 1;
        }
        for line in include_str!("fixtures/amp.csv")
            .lines()
            .skip(1)
            .filter(|l| l.starts_with("Object-"))
        {
            let f: Vec<_> = line.split(',').collect();
            let (kind, usage) = match f[0] {
                "Object-Scroll-none" => (Kind::Scroll, 4),
                "Object-Potion-none" => (Kind::Potion, 5),
                "Object-Grenade-none" => (Kind::Grenade, 2),
                _ => panic!(),
            };
            let r = Item {
                template: f[2],
                instance: ID,
                stat: f[1],
                grams: 100,
                parents: &[],
                object: true,
                usage,
            };
            assert_eq!(r.classify(None), Some(kind));
            count += 1;
        }
        assert_eq!(count, 22);
    }
    #[test]
    fn inherited_kind_and_forced_visibility() {
        let ancestors = [String::from("_MagicScroll")];
        let mut item = Item {
            template: ID,
            instance: ID,
            grams: 120,
            parents: &ancestors,
            object: true,
            stat: "Mod_Scroll",
            usage: 0,
        };
        assert_eq!(item.classify(None), Some(Kind::Scroll));
        assert!(item.classify(Some(false)).is_none());
        item.grams = 3000;
        assert!(item.classify(None).is_none());
        assert_eq!(item.classify(Some(true)), Some(Kind::Scroll));
        item.instance = "";
        assert!(item.classify(Some(true)).is_none());
    }
}
