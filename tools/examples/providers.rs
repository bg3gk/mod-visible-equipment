//! Offline checks for the private cinematic model and shared shield names.
//! A zero model token cannot prove that the entity was destroyed.
use serde_json::{Value, json};
use std::{collections::BTreeSet, env, fs, io};

const VE: &str = "gwynerva/visible-equipment";
const BOW: &str = "example/dialogue-bow";
// Disagreement, hide, show, release, show, hide, release.
const CHOICES: [Option<bool>; 7] = [
    None,
    Some(false),
    Some(true),
    None,
    Some(true),
    Some(false),
    None,
];

fn positive(value: &Value) -> Option<u64> {
    value.as_u64().filter(|&n| n != 0)
}

fn digest(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|s| s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit()))
}

fn private(receipts: &[Value]) -> Result<Value, String> {
    if receipts.len() != CHOICES.len() {
        return Err("Expected seven inspector details".into());
    }
    let first = &receipts[0];
    let origin = &first["identity"];
    let initial = &first["inputs"];
    let selector = &initial["target"]["selector"];
    let claims = &initial["contributions"];
    if claims.as_object().is_none_or(|m| m.len() != 2)
        || initial["target"]["provider"]["generation"] != claims[VE]["generation"]
        || [VE, BOW].iter().any(|&name| {
            let claim = &claims[name];
            positive(&claim["generation"]).is_none()
                || claim["revision"]["version"]
                    .as_str()
                    .is_none_or(str::is_empty)
                || !digest(&claim["revision"]["sha256"])
        })
    {
        return Err("Expected exact VE and Dialogue Bow package revisions".into());
    }
    if positive(&origin["pid"]).is_none()
        || positive(&origin["created"]).is_none()
        || !digest(&origin["image"])
        || !matches!(origin["renderer"].as_str(), Some("dx11" | "vulkan"))
        || origin["session"].as_str().is_none_or(str::is_empty)
        || first["profile_id"].as_str().is_none_or(str::is_empty)
        || selector["scene"] != "Cinematic"
        || selector["view"] != "4"
        || selector["slot"] != "RangedMainHand"
        || selector["property"] != "visible"
        || selector["side"] != "Client"
        || selector["phase"] != "visibility"
        || selector["operation"]["operation"] != "gatekit/equipment.visibility"
        || selector["operation"]["generation"] != 1
        || initial["target"]["provider"]["package"] != VE
        || claims[VE]["proposal"]["Replace"]["Flag"] != true
        || claims[BOW]["proposal"]["Replace"]["Flag"] != false
    {
        return Err("Expected a cinematic copy with a disputed ranged main hand".into());
    }
    let mut last_sequence = 0;
    let mut last_revision = 0;
    let mut last_visible = false;
    let mut last_generation = 0;
    let mut generations = BTreeSet::new();
    let mut models = BTreeSet::new();
    let mut reads = Vec::new();
    for (d, choice) in receipts.iter().zip(CHOICES) {
        let i = &d["inputs"];
        let t = &i["target"];
        let k = &t["instance"];
        let base = &initial["target"];
        let n = positive(&i["sequence"]).ok_or("Missing receipt sequence")?;
        let revision = positive(&t["provider_revision"]).ok_or("Missing provider revision")?;
        let generation = positive(&k["generation"]).ok_or("Missing instance generation")?;
        let model = k["model"].as_u64().ok_or("Missing model token")?;
        let skeleton = k["skeleton"].as_u64().ok_or("Missing skeleton token")?;
        if d["identity"] != *origin
            || d["profile_id"] != first["profile_id"]
            || d["stale"] != false
            || d["acknowledged"] != true
            || !d["preview"].is_null()
            || t["selector"] != *selector
            || t["provider"] != base["provider"]
            || i["epoch"] != initial["epoch"]
            || i["epoch"] != k["world"]
            || t["camera"].as_u64().is_none()
            || t["camera"] != base["camera"]
            || i["contributions"] != initial["contributions"]
            || i["failures"] != json!([])
            || i["compatibility"] != json!([])
            || positive(&t["item"]).is_none()
            || t["item"] != base["item"]
            || ["entity", "world"]
                .iter()
                .any(|&key| positive(&k[key]).is_none() || k[key] != base["instance"][key])
            || n <= last_sequence
            || revision <= last_revision
            || i["baseline"]["revision"] != generation
            || i["baseline"]["value"]["Flag"] != false
        {
            return Err(format!(
                "Receipt #{n} has a stale, inconsistent or different target"
            ));
        }
        let decision = &d["decision"];
        let matches = match choice {
            None => {
                decision["reason"] == "Disagreement"
                    && decision["value"].is_null()
                    && decision["accepted"] == json!([])
                    && i["preference"].is_null()
            }
            Some(show) => {
                let owner = if show { VE } else { BOW };
                decision["reason"] == "Player"
                    && decision["value"]["Flag"] == show
                    && decision["accepted"] == json!([owner])
                    && i["preference"]["choice"]["prefer"] == owner
            }
        };
        let visible = choice == Some(true);
        if !matches
            || visible != (model != 0)
            || (!visible && skeleton != 0)
            || (visible && (d["observed"] != true || !models.insert(model)))
            || (!visible && !d["observed"].is_null() && d["observed"] != false)
            || (!d["applied"].is_null() && d["applied"] != visible)
            || (last_generation != 0 && visible != last_visible && generation == last_generation)
            || (generation != last_generation && !generations.insert(generation))
        {
            return Err(format!(
                "Receipt #{n} did not complete the expected model transition"
            ));
        }
        reads.push(json!({"sequence":n,"generation":generation,"model":model,
            "decision":choice,"applied":d["applied"],"observed":d["observed"]}));
        last_generation = generation;
        last_visible = visible;
        last_sequence = n;
        last_revision = revision;
    }
    Ok(
        json!({"renderer":origin["renderer"],"session":origin["session"],"profile_id":first["profile_id"],
            "contributions":claims,"entity":initial["target"]["instance"]["entity"],
            "item":initial["target"]["item"],"reads":reads}),
    )
}

fn field<'a>(line: &'a str, name: &str) -> Result<&'a str, String> {
    line.split_ascii_whitespace()
        .find_map(|part| part.strip_prefix(name))
        .ok_or_else(|| format!("Missing {name} in {line}"))
}

fn journal(log: &str) -> Result<(&str, u64), String> {
    let mut run = None;
    let mut segment = 0;
    let mut closed = false;
    for (index, line) in log.lines().enumerate() {
        let err = || format!("Incomplete or inconsistent journal at line {}", index + 1);

        if closed {
            return Err(err());
        }
        if line.contains(" Journal run=") {
            let current = field(line, "run=")?;
            segment += 1;
            if current.is_empty()
                || run.is_some_and(|id| id != current)
                || field(line, "segment=")?.parse::<u64>().map_err(|_| err())? != segment
            {
                return Err(err());
            }
            run = Some(current);
        } else if run.is_none()
            || line.contains(" Journal dropped")
            || line.contains(" Journal oversized")
            || line.contains(" Journal capacity")
        {
            return Err(err());
        } else if line.ends_with(" Journal closed") {
            closed = true;
        }
    }
    if !closed {
        return Err("Journal did not close".into());
    }
    Ok((run.ok_or("Missing run")?, segment))
}

fn retirement(log: &str) -> Result<Value, String> {
    let (run, segments) = journal(log)?;
    let mut copies = std::collections::BTreeMap::new();
    let mut observations = Vec::new();
    let mut subject = None;
    for line in log.lines() {
        let create = line.contains(" Timeline slot=5 prop=");
        if !create && !line.contains(" Private prop=") {
            continue;
        }
        let prop = field(line, "prop=")?;
        let allocation = field(line, "allocation=")?
            .parse::<u64>()
            .map_err(|_| "Invalid allocation")?;
        if create {
            let target = (
                field(line, "world=")?,
                field(line, "actor=")?,
                field(line, "item=")?,
            );
            if *subject.get_or_insert(target) != target {
                return Err("Different actor, world or item".into());
            }
            if allocation == 0 || copies.insert(allocation, (prop, target, None)).is_some() {
                return Err("Duplicate or invalid allocation".into());
            }
            continue;
        }
        // Other private props may belong to inventory previews or shields.
        let Some((handle, target, state)) = copies.get_mut(&allocation) else {
            continue;
        };
        if *handle != prop {
            return Err(format!("Handle changed for allocation {allocation}"));
        }
        let component = field(line, "component=")?;
        match (*state, field(line, "release=")?, component) {
            (None, "Submitted", "present") => *state = Some(false),
            (Some(false), "Gone", "expired" | "absent") => {
                *state = Some(true);
                observations.push(json!({"allocation":allocation, "prop":prop,
                    "world":target.0, "actor":target.1, "item":target.2, "component":component}));
            }
            _ => {
                return Err(format!(
                    "Unconfirmed or inconsistent release of {allocation}"
                ));
            }
        }
    }
    if observations.len() < 2 || observations.len() != copies.len() {
        return Err("Need two complete withdrawals for the same displayed actor and item".into());
    }
    Ok(json!({"run":run,"segments":segments,"withdrawals":observations}))
}

fn shield(log: &str, reload: bool) -> Result<Value, String> {
    let (run, segment) = journal(log)?;
    let mut live = BTreeSet::new();
    let mut declared = BTreeSet::new();
    let mut last = (0, 0);
    let mut worlds = 0;
    let mut committed = false;
    let mut restored = 0;
    let mut rechecks = 0_u64;
    for (index, line) in log.lines().enumerate() {
        let err = || {
            format!(
                "Incomplete or inconsistent shield evidence at line {}",
                index + 1
            )
        };
        let number = |name| field(line, name)?.parse::<u64>().map_err(|_| err());
        if line.contains(" Shield sheath bindings ready fields=") {
            let count = number("fields=")?;
            if count == 0 {
                return Err(
                    "The native bank needed no writes. Restoration was not exercised".into(),
                );
            }
            if committed || count != live.len() as u64 || (!declared.is_empty() && declared != live)
            {
                return Err(err());
            }
            declared = live.clone();
            committed = true;
        } else if line.contains(" Shield sheath ") {
            let id = (number("world=")?, number("generation=")?);
            let key = field(line, "field=")?;
            if !matches!(
                key,
                "equipment.shield.parent.3"
                    | "equipment.shield.parent.5"
                    | "equipment.shield.child.9"
                    | "equipment.shield.child.10"
            ) {
                return Err(err());
            }
            let repeated = if line.contains(" rechecks=") {
                number("rechecks=")?
            } else {
                0
            };
            match (number("action=")?, field(line, "result=")?) {
                (2, "installed") if repeated == 0 => {
                    if live.is_empty() {
                        if id.0 <= last.0 || id.1 <= last.1 {
                            return Err(err());
                        }
                        last = id;
                        worlds += 1;
                    }
                    if committed || id != last || !live.insert(key) {
                        return Err(err());
                    }
                }
                (4, "restored") if committed && id == last && live.remove(key) => {
                    rechecks = rechecks.checked_add(repeated).ok_or_else(err)?;
                    restored += 1;
                    if live.is_empty() {
                        committed = false
                    }
                }
                _ => return Err(err()),
            }
        }
    }
    if !live.is_empty() || restored == 0 || (reload && worlds < 2) {
        return Err(
            "Need a closed journal with all registrations restored and the requested world count"
                .into(),
        );
    }
    Ok(
        json!({"run":run,"segments":segment,"worlds":worlds,"fields":declared,"restorations":restored,"rechecks":rechecks}),
    )
}

fn main() -> io::Result<()> {
    let mut args = env::args_os().skip(1);
    let mode = args.next().unwrap_or_default();
    let files = args
        .map(fs::read_to_string)
        .collect::<io::Result<Vec<_>>>()?;
    let result = match mode.to_str() {
        Some("private") => {
            let receipts = files
                .iter()
                .map(|s| serde_json::from_str(s))
                .collect::<Result<Vec<Value>, _>>()?;
            private(&receipts)
        }
        Some("retirement") => retirement(&files.concat()),
        Some("shield" | "reload") => shield(&files.concat(), mode == "reload"),
        _ => Err(
            "Expected private <seven detail JSON files> or retirement|shield|reload <trace segments in order>"
                .into(),
        ),
    };
    println!("{}", result.map_err(io::Error::other)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retirement_needs_independent_component_readback_for_each_allocation() {
        let log = "0 Journal run=game segment=1
1 Timeline slot=5 prop=a allocation=21 world=1 actor=b item=c
2 Private prop=a allocation=21 release=Submitted component=present
3 Private prop=a allocation=21 release=Gone component=expired
4 Timeline slot=5 prop=a allocation=22 world=1 actor=b item=c
5 Private prop=a allocation=22 release=Submitted component=present
6 Private prop=a allocation=22 release=Gone component=absent
7 Journal closed\n";
        assert_eq!(retirement(log).unwrap()["withdrawals"][1]["allocation"], 22);
        for invalid in [
            log.replace("component=expired", "component=present"),
            log.replace("release=Gone", "release=Replaced"),
            log.replace("allocation=22", "allocation=21"),
            log.replace("6 Private prop=a", "6 Private prop=b"),
            log.replacen("item=c", "item=d", 1),
            log.replace("6 Private", "6 Unconfirmed"),
            log.replace("5 Private", "5 Unconfirmed"),
        ] {
            assert!(retirement(&invalid).is_err(), "{invalid}");
        }
    }

    fn generation(world: u64) -> String {
        format!(
            "1 Shield sheath world={world} generation={world} field=equipment.shield.parent.3 action=2 result=installed\n2 Shield sheath bindings ready fields=1\n3 Shield sheath world={world} generation={world} field=equipment.shield.parent.3 action=4 result=restored\n"
        )
    }

    #[test]
    fn retained_verifications_are_separate_from_real_installations() {
        let valid = format!(
            "0 Journal run=game segment=1\n{}7 Journal closed\n",
            generation(1).replace("result=restored", "result=restored rechecks=10")
        );
        let result = shield(&valid, false).unwrap();
        assert_eq!(result["restorations"], 1);
        assert_eq!(result["rechecks"], 10);
        let first = valid.lines().nth(1).unwrap();
        for bad in [
            valid.replace(first, &format!("{first}\n{first}")),
            valid.replace("3 Shield", &format!("{first}\n3 Shield")),
            valid.replace("result=installed", "result=installed rechecks=2"),
            valid.replace("rechecks=10", "rechecks=unknown"),
        ] {
            assert!(shield(&bad, false).is_err());
        }
    }

    #[test]
    fn every_name_requires_independent_restoration_in_the_same_generation() {
        let log = format!(
            "0 Journal run=game segment=1\n{}{}7 Journal closed\n",
            generation(1),
            generation(3)
        );
        assert_eq!(shield(&log, true).unwrap()["restorations"], 2);
        for invalid in [
            log.replace("restored", "displaced"),
            log.replace("world=3", "world=1"),
            log.replace("fields=1", "fields=2"),
            log.replace("segment=1", "segment=2"),
            log.replace(
                "7 Journal closed",
                "7 Journal dropped records=2\n8 Journal closed",
            ),
            log.replace("7 Journal closed", ""),
            log.replace(&generation(1), ""),
        ] {
            assert!(shield(&invalid, true).is_err(), "{invalid}")
        }
    }

    fn evidence() -> Vec<Value> {
        CHOICES.into_iter().enumerate().map(|(i,choice)|{
            let visible=choice==Some(true);
            let generation=100+i;
            let mut d=json!({
                "identity":{"pid":1,"created":2,"image":"0".repeat(64),"renderer":"vulkan","session":"s"},
                "profile_id":"p","stale":false,"acknowledged":true,"preview":null,"applied":null,"observed":choice.filter(|x| *x),
                "inputs":{"sequence":i+1,"epoch":1,"failures":[],"compatibility":[],
                    "baseline":{"revision":generation,"value":{"Flag":false}},
                    "contributions":{
                        (VE):{"generation":1,"revision":{"version":env!("CARGO_PKG_VERSION"),"sha256":"a".repeat(64)},"proposal":{"Replace":{"Flag":true}}},
                        (BOW):{"generation":2,"revision":{"version":"1.0.0","sha256":"b".repeat(64)},"proposal":{"Replace":{"Flag":false}}}
                    },
                    "target":{"item":12,"provider":{"package":VE,"generation":1},"provider_revision":i+1,"camera":0,
                        "instance":{"entity":9,"world":1,"generation":generation,"model":if visible {generation}else{0},"skeleton":0},
                        "selector":{"scene":"Cinematic","view":"4","side":"Client","phase":"visibility","property":"visible","slot":"RangedMainHand","operation":{"operation":"gatekit/equipment.visibility","generation":1}}
                    }
                },
                "decision":{"reason":"Disagreement","accepted":[],"value":null}
            });
            if let Some(show)=choice {
                let owner=if show {VE} else {BOW};
                d["decision"]=json!({"reason":"Player","accepted":[owner],"value":{"Flag":show}});
                d["inputs"]["preference"]=json!({"choice":{"prefer":owner}});
            }
            d
        }).collect()
    }

    #[test]
    fn private_check_requires_the_same_two_package_revisions_and_exact_item() {
        let mut rows = evidence();
        let item = (1_u64 << 53) + 1;
        for row in &mut rows {
            row["inputs"]["target"]["item"] = json!(item);
        }
        let report = private(&rows).unwrap();
        assert_eq!(report["item"], item);
        assert_eq!(report["contributions"][BOW]["generation"], 2);
        assert!(report["reads"][0]["observed"].is_null());
        for row in &mut rows {
            row["inputs"]["contributions"][BOW]["revision"]["sha256"] = json!("incomplete");
        }
        assert!(private(&rows).is_err());
        for row in &mut rows {
            let claims = row["inputs"]["contributions"].as_object_mut().unwrap();
            let mut other = claims.remove(BOW).unwrap();
            other["revision"]["sha256"] = json!("b".repeat(64));
            claims.insert("example/other-rule".into(), other);
        }
        assert!(private(&rows).is_err());
    }

    #[test]
    fn release_does_not_adopt_a_temporary_weapon_as_the_baseline() {
        let rows = evidence();
        assert!(private(&rows).is_ok());
        for (index, path, value) in [
            (3, "/inputs/target/instance/model", json!(102)),
            (3, "/inputs/baseline/value/Flag", json!(true)),
            (4, "/inputs/target/instance/model", json!(102)),
            (4, "/identity/pid", json!(33)),
            (2, "/observed", Value::Null),
            (3, "/observed", json!("unknown")),
            (
                4,
                "/inputs/contributions/example~1dialogue-bow/generation",
                json!(3),
            ),
            (
                4,
                "/inputs/contributions/example~1dialogue-bow/revision/sha256",
                json!("c".repeat(64)),
            ),
            (5, "/inputs/target/provider/generation", json!(3)),
            (5, "/inputs/target/instance/entity", json!(12)),
            (5, "/stale", json!(true)),
        ] {
            let mut broken = rows.clone();
            *broken[index].pointer_mut(path).unwrap() = value;
            assert!(private(&broken).is_err(), "{path}");
        }
    }
}
