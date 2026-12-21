//! Resolve each root template once per accepted Host resource generation.
use crate::settings::uuid;
use glam::{EulerRot, Quat};
use serde::Deserialize;
use std::{
    collections::HashMap,
    sync::{Arc, LazyLock, RwLock},
};

pub(crate) const BELT_SCHEMA: &str = "gwynerva/visible-equipment/belt";

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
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
#[serde(deny_unknown_fields)]
struct Entry {
    show: Option<bool>,
    rotation: Option<[f32; 3]>,
    scale: Option<f32>,
    effect: Option<String>,
    kind: Option<Kind>,
    instance: Option<String>,
    stat: Option<String>,
}
#[derive(Default, Clone, PartialEq, Debug)]
pub(super) struct Rule {
    pub show: Option<bool>,
    pub rotation: Quat,
    pub scale: Option<f32>,
    pub effect: Option<String>,
    kind: Option<Kind>,
    instance: Option<String>,
    stat: Option<String>,
}

#[derive(Default)]
pub(super) struct Rules {
    entries: HashMap<String, Rule>,
}
impl Rules {
    fn decode(bytes: &[u8]) -> Result<Self, String> {
        let entries: HashMap<String, Entry> =
            serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        let mut rules = Self::default();
        for (id, r) in entries {
            let angles = r.rotation.unwrap_or_default();
            if !uuid(&id)
                || id.bytes().any(|b| b.is_ascii_uppercase())
                || r.instance.as_ref().is_some_and(|s| !uuid(s))
                || r.stat.as_ref().is_some_and(String::is_empty)
                || r.kind.is_none() && (r.instance.is_some() || r.stat.is_some())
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
                return Err(format!("Invalid belt rule for {id}"));
            }
            let [x, y, z] = angles.map(|v| v.rem_euclid(360.).to_radians());
            rules.entries.insert(
                id,
                Rule {
                    show: r.show,
                    rotation: Quat::from_euler(EulerRot::XYZ, x, y, z),
                    scale: r.scale,
                    effect: r.effect,
                    kind: r.kind,
                    instance: r.instance,
                    stat: r.stat,
                },
            );
        }
        Ok(rules)
    }
    pub fn get(&self, template: &str) -> Rule {
        self.entries.get(template).cloned().unwrap_or_default()
    }
}

#[derive(Default)]
struct Current {
    generation: Option<u64>,
    rules: Arc<Rules>,
    attempt: u64,
    pending: Option<Arc<Rules>>,
}
impl Current {
    fn prepare(&mut self, generation: u64, rules: Arc<Rules>) -> bool {
        if generation <= self.attempt || self.generation.is_some_and(|old| generation <= old) {
            return false;
        }
        self.attempt = generation;
        self.pending = Some(rules);
        true
    }

    fn finish(&mut self, generation: u64, commit: bool) -> bool {
        if generation != self.attempt {
            return false;
        }
        let Some(rules) = self.pending.take() else {
            return false;
        };
        !commit || self.accept(generation, rules)
    }

    fn accept(&mut self, generation: u64, rules: Arc<Rules>) -> bool {
        if self.generation.is_some_and(|old| old >= generation) {
            return false;
        }
        self.generation = Some(generation);
        self.rules = rules;
        true
    }
}
static RULES: LazyLock<RwLock<Current>> = LazyLock::new(RwLock::default);
pub(super) fn snapshot() -> Arc<Rules> {
    RULES
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .rules
        .clone()
}

pub(crate) fn resolved(
    event: Option<&gatekit_sdk::Event>,
    read: impl FnOnce() -> Result<Vec<u8>, String>,
) -> Result<(), String> {
    use gatekit_sdk::{RESOURCE_ABORT, RESOURCE_COMMIT, RESOURCE_PREPARE};
    let generation = event.map_or(0, |e| e.generation);
    let phase = event.map(|e| e.value);
    let candidate = match phase {
        None | Some(RESOURCE_PREPARE) => Some(Arc::new(Rules::decode(&read()?)?)),
        Some(RESOURCE_COMMIT | RESOURCE_ABORT) => None,
        _ => return Err("Unknown resource event".into()),
    };
    let mut current = RULES.try_write().map_err(|_| "Belt rules busy")?;
    if !crate::host::active() {
        return Err("Session closed".into());
    }
    match (phase, candidate) {
        (None, Some(rules)) if current.accept(0, rules.clone()) => {}
        (Some(RESOURCE_PREPARE), Some(rules)) if current.prepare(generation, rules.clone()) => {
            return Ok(());
        }
        (Some(RESOURCE_ABORT), _) => {
            current.finish(generation, false);
            return Ok(());
        }
        (Some(RESOURCE_COMMIT), _) if current.finish(generation, true) => {}
        _ => return Err("Stale resource generation".into()),
    }
    let count = current.rules.entries.len();
    drop(current);
    crate::log(format!(
        "Accepted {count} belt rules for resource generation {generation}"
    ));
    Ok(())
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
    pub fn classify(&self, rule: &Rule) -> Option<Kind> {
        use Kind::*;
        let show = rule.show;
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
        if let Some(kind) = rule.kind
            && rule.stat.as_deref().is_none_or(|stat| stat == self.stat)
        {
            return rule
                .instance
                .as_deref()
                .is_none_or(|id| id.eq_ignore_ascii_case(self.instance))
                .then_some(kind);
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
    fn staged_rules_are_private_and_only_the_matching_attempt_can_publish() {
        let mut current = Current::default();
        let old = current.rules.clone();
        let next = Arc::new(Rules::default());
        assert!(current.prepare(1, next.clone()));
        assert!(Arc::ptr_eq(&current.rules, &old));
        assert!(current.finish(1, false));
        assert!(!current.prepare(1, next.clone()));
        assert!(current.prepare(2, next.clone()));
        assert!(!current.finish(1, false));
        assert!(!current.finish(1, true));
        assert!(Arc::ptr_eq(&current.rules, &old));
        assert!(current.finish(2, true));
        assert!(Arc::ptr_eq(&current.rules, &next));
        assert!(!current.finish(2, true));
        assert_eq!(Arc::strong_count(&old), 1);
    }

    #[test]
    fn stale_publications_and_invalid_rules_preserve_accepted_generation() {
        let mut current = Current::default();
        let bytes = format!(
            r#"{{"{ID}":{{"show":false,"rotation":[0,12,0],"scale":0.95,"effect":"Abjuration"}}}}"#
        );
        let rules = Arc::new(Rules::decode(bytes.as_bytes()).unwrap());
        assert!(current.accept(2, rules.clone()));
        assert!(!current.accept(1, Arc::default()));
        assert!(!current.accept(2, Arc::default()));
        assert_eq!(current.rules.get(ID).show, Some(false));
        assert_eq!(current.rules.get(ID).scale, Some(0.95));
        for value in [
            r#"{"scale":0}"#,
            r#"{"instance":"unknown"}"#,
            r#"{"effect":"../bad"}"#,
            r#"{"rotation":[0]}"#,
        ] {
            assert!(Rules::decode(format!(r#"{{"{ID}":{value}}}"#).as_bytes()).is_err());
        }
        assert!(current.accept(3, Arc::default()));
        assert_eq!(current.rules.get(ID), Rule::default());
        assert_eq!(rules.get(ID).show, Some(false));
    }
    #[test]
    fn story_and_amp_items() {
        let mut count = 0;
        let source = include_str!("../../BeltRules/rules.toml")
            .parse::<toml::Table>()
            .unwrap();
        for op in source["operations"].as_array().unwrap() {
            let template = op["record"]["id"].as_str().unwrap();
            let value = &op["action"]["value"];
            let json = serde_json::json!({(template):value});
            let rule = Rules::decode(&serde_json::to_vec(&json).unwrap())
                .unwrap()
                .get(template);
            let Some(kind) = rule.kind else {
                assert_eq!(rule.effect.as_deref(), Some("Revivify"));
                continue;
            };
            let r = Item {
                template,
                instance: rule.instance.as_deref().unwrap_or(ID),
                stat: rule.stat.as_deref().unwrap_or("Story"),
                grams: 10,
                parents: &[],
                object: false,
                usage: 0,
            };
            assert_eq!(r.classify(&rule), Some(kind));
            if rule.instance.is_some() {
                let mut forced = rule.clone();
                forced.show = Some(true);
                assert!(Item { instance: ID, ..r }.classify(&forced).is_none());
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
            assert_eq!(r.classify(&Rule::default()), Some(kind));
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
        assert_eq!(item.classify(&Rule::default()), Some(Kind::Scroll));
        assert!(
            item.classify(&Rule {
                show: Some(false),
                ..Default::default()
            })
            .is_none()
        );
        item.grams = 3000;
        assert!(item.classify(&Rule::default()).is_none());
        assert_eq!(
            item.classify(&Rule {
                show: Some(true),
                ..Default::default()
            }),
            Some(Kind::Scroll)
        );
        item.instance = "";
        assert!(
            item.classify(&Rule {
                show: Some(true),
                ..Default::default()
            })
            .is_none()
        );
    }
}
