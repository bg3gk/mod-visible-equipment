//! Offline Basic_Level_A cross-check against a verified story-catalog replay.
//! Instance UUIDs are server evidence. VE observes client handles and roots.
use super::{Mode, Result, Target, field, handle, pair, read, segments};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
};

const HERO: &str = "c7c13742-bacd-460a-8f65-f864fe41f255";
const ORIGINAL: &str = "c1c3e4fb-d68c-4e10-afdc-d4550238d50e";
const REVIVIFY: &str = "VE_ScrollHalo_Revivify";
// Keep the expected classification independent of the code under test.
const GROUPS: [&[(&str, &str)]; 3] = [
    &[
        ("Fireball", "Evocation"),
        ("RayOfSickness", "Necromancy"),
        ("FeatherFall", "Transmutation"),
    ],
    &[
        ("MageArmor", "Abjuration"),
        ("Grease", "Conjuration"),
        ("DetectThoughts", "Divination"),
    ],
    &[("CharmPerson", "Enchantment"), ("Invisibility", "Illusion")],
];

fn require(ok: bool, message: &str) -> Result<()> {
    if !ok {
        return Err(message.to_owned().into());
    }
    Ok(())
}

fn guid(value: &Value) -> Result<&str> {
    let id = value.as_str().ok_or("Missing UUID")?;
    require(
        id.len() == 36
            && id.bytes().enumerate().all(|(i, c)| {
                if matches!(i, 8 | 13 | 18 | 23) {
                    c == b'-'
                } else {
                    c.is_ascii_hexdigit() && !c.is_ascii_uppercase()
                }
            })
            && id.bytes().any(|c| c != b'-' && c != b'0'),
        "Invalid UUID",
    )?;
    Ok(id)
}

type Expected = BTreeMap<String, String>;

fn expected(story: &Value) -> Result<Expected> {
    let set = &story["scrolls"];
    let stamp = &story["armed"];
    require(
        story["verified"] == "scrolls"
            && story["generations"] == 2
            && story["gameplay_samples"] == 2
            && story["reload_observed"] == true
            && story["initial_items"] == 17
            && stamp["build"] == 27290467
            && stamp["pid"].as_u64().is_some_and(|p| p != 0)
            && stamp["born"].as_u64().is_some_and(|p| p != 0)
            && stamp["session"]
                .as_str()
                .is_some_and(|s| s.len() == 32 && s.bytes().all(|c| c.is_ascii_hexdigit()))
            && stamp["sha256"]
                .as_str()
                .is_some_and(|s| s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit()))
            && set["ready"] == false
            && set["restored"] == true
            && set["world"] == 2,
        "Expected a verified story-catalog scrolls report after quickload",
    )?;
    let plan = set["selector"]
        .as_u64()
        .and_then(|s| s.checked_sub(1))
        .and_then(|i| GROUPS.get(i as usize))
        .ok_or("Invalid scroll selector")?;
    let rows = set["added"].as_array().ok_or("Missing scroll additions")?;
    require(rows.len() == plan.len(), "Wrong scroll count")?;
    let mut ids = BTreeSet::from([HERO, ORIGINAL]);
    let mut keys = Expected::from([(ORIGINAL.into(), REVIVIFY.into())]);
    for (row, (role, school)) in rows.iter().zip(*plan) {
        let root = guid(&row["template"])?;
        require(
            row["role"] == *role && ids.insert(root) && ids.insert(guid(&row["instance"])?),
            "Wrong scroll role or duplicate UUID",
        )?;
        keys.insert(root.into(), format!("VE_ScrollHalo_{school}"));
    }
    Ok(keys)
}

fn lane_array(line: &str, name: &str, radix: u32) -> Result<[u64; 4]> {
    let body = line
        .split_once(name)
        .and_then(|(_, v)| v.split_once(']'))
        .ok_or("Missing belt array")?
        .0;
    let values = body
        .split(',')
        .map(|s| u64::from_str_radix(s.trim(), radix))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    values
        .try_into()
        .map_err(|_| format!("Invalid belt array {name}").into())
}

fn lanes(line: &str, name: &str) -> Result<[bool; 4]> {
    let bits: [u8; 4] = field(line, name)?.as_bytes().try_into()?;
    require(
        bits.iter().all(|b| matches!(b, b'0' | b'1')),
        "Invalid belt mask",
    )?;
    Ok(bits.map(|b| b == b'1'))
}

#[derive(Default)]
struct Alignment {
    matched: usize,
    max_target_to_actual_mm: f64,
    max_support_drift_mm: f64,
}
impl Alignment {
    fn observe(&mut self, line: &str) -> Result<()> {
        let actual = super::position(line, " actual=")?.ok_or("Missing effect position")?;
        require(
            Some(actual) == super::position(line, " emitter=")?,
            "The effect position does not match the requested emitter",
        )?;
        let vector = |key: &str| {
            let (raw, _) = line
                .split_once(key)
                .and_then(|(_, v)| v.split_once(']'))
                .ok_or("Missing attachment vector")?;
            super::coordinates(raw)
        };
        let distance = |a: [f32; 3], b: [f32; 3]| {
            a.into_iter()
                .zip(b)
                .map(|(x, y)| (f64::from(x) - f64::from(y)).powi(2))
                .sum::<f64>()
                .sqrt()
        };
        // target and actual are world positions in metres. The support
        // displacement is already a vector in parent-local millimetres.
        let offset = distance(vector(" target=[")?, actual) * 1000.;
        let drift = distance(vector(" drift_mm=[")?, [0.; 3]);
        self.matched += 1;
        self.max_target_to_actual_mm = self.max_target_to_actual_mm.max(offset);
        self.max_support_drift_mm = self.max_support_drift_mm.max(drift);
        Ok(())
    }
}

#[derive(Default)]
struct Effect {
    id: u64,
    salt: Option<u8>,
    ready: Option<(u64, u64)>,
    ended: bool,
}

struct Model {
    target: Target,
    root: String,
    key: String,
    source: u64,
    model: u64,
    generation: u64,
    frame: u64,
    effect: Effect,
}

#[derive(Default)]
struct World {
    actor: u64,
    sources: BTreeMap<u64, String>,
    models: BTreeMap<(u64, u64), Model>,
    props: BTreeMap<u64, (u64, u8, u64)>,
    effects: BTreeMap<u64, (u64, u64)>,
    gone: BTreeSet<u64>,
    baseline: Option<Value>,
    group: Option<Value>,
    released: Option<u64>,
    retired_at: u64,
    hero: bool,
    campaign: bool,
}

impl World {
    fn observe(
        &mut self,
        line: &str,
        keys: &Expected,
        reload: bool,
        alignment: &mut Alignment,
    ) -> Result<()> {
        let frame = field(line, "frame=")?.parse::<u64>()?;
        if line.contains(" Belt lifetime ") {
            let n = format!("{}/{}", self.props.len(), self.effects.len());
            if !self.effects.is_empty()
                && field(line, "pending=")? == "0"
                && field(line, "registered=")? == n
                && field(line, "submitted=")? == n
                && field(line, "gone=")? == n
                && field(line, "replaced=")? == "0/0"
                && self.gone.len() == self.props.len() + self.effects.len()
            {
                require(
                    self.released.is_none() && frame >= self.retired_at,
                    "Duplicate or out-of-order retirement summary",
                )?;
                self.released = Some(frame);
            }
            return Ok(());
        }
        let actor = handle(line, "actor=")?;
        require(
            actor == handle(line, "owner=")? && (self.actor == 0 || self.actor == actor),
            "Expected one world inventory owner",
        )?;
        self.actor = actor;
        if line.contains(" Belt retired ") {
            return self.retire(line, frame);
        }
        require(
            field(line, "view=")? == "World",
            "Unexpected copy in scroll control",
        )?;
        if line.contains(" Belt state ") {
            return self.state(line, keys, reload, frame);
        }
        let target = Target::read(line)?;
        let index = (target.serial, target.model);
        require(self.released.is_none(), "Data after complete retirement")?;
        if line.contains(" Belt model ") {
            let root = field(line, "item=")?;
            let source = handle(line, "source=")?;
            let key = field(line, "key=")?;
            let model = handle(line, "model=")?;
            let generation = handle(line, "generation=")?;
            handle(line, "skeleton=")?;
            require(
                field(line, "type=")? == "Scroll"
                    && keys.get(root).is_some_and(|k| k == key)
                    && (root == ORIGINAL || !reload && self.baseline.is_some())
                    && source != target.prop
                    && source != actor
                    && !self.gone.contains(&target.prop)
                    && !self.effects.contains_key(&target.prop)
                    && !self.models.values().any(|m| m.generation == generation),
                "Unexpected scroll, source, type, key or generation",
            )?;
            let last = self
                .models
                .range((target.serial, 0)..=(target.serial, u64::MAX))
                .next_back()
                .map_or(0, |((_, n), _)| *n);
            require(
                last.checked_add(1) == Some(target.model),
                "Missing or repeated model publication",
            )?;
            self.register(target.prop, target.serial, target.slot, source)?;
            self.source(source, root)?;
            require(
                self.models
                    .insert(
                        index,
                        Model {
                            target,
                            root: root.into(),
                            key: key.into(),
                            source,
                            model,
                            generation,
                            frame,
                            effect: Effect::default(),
                        },
                    )
                    .is_none(),
                "Repeated model",
            )?;
            return Ok(());
        }
        if line.contains(" FX pose ") {
            let item = field(line, "item=")?;
            require(
                !self.models.values().any(|other| {
                    other.target != target
                        && other.effect.id != 0
                        && !other.effect.ended
                        && (other.target.slot == target.slot
                            || other.target.serial == target.serial
                            || other.root == item)
                }),
                "Overlapping live scroll effects",
            )?;
        }
        let m = self
            .models
            .get_mut(&index)
            .ok_or("Effect without a published model")?;
        require(
            m.target == target && frame >= m.frame && !m.effect.ended,
            "Mismatched or retired effect target",
        )?;
        m.frame = frame;
        if line.contains(" FX end ") {
            require(m.effect.id != 0, "End before first pose")?;
            m.effect.ended = true;
            return Ok(());
        }
        let id = handle(line, "id=")?;
        require(
            field(line, "key=")? == m.key
                && field(line, "item=")? == m.root
                && !self.gone.contains(&target.prop)
                && !self.sources.contains_key(&id)
                && !self.props.contains_key(&id)
                && !self.gone.contains(&id)
                && id != m.source
                && id != actor,
            "Wrong item, effect key or handle",
        )?;
        let fx = &mut m.effect;
        if fx.id == 0 {
            require(
                field(line, "issued=")? == "true" && self.effects.insert(id, index).is_none(),
                "Missing issuance or duplicate emitter",
            )?;
            fx.id = id;
        } else {
            require(
                fx.id == id && field(line, "issued=")? == "false",
                "Repeated or changed effect",
            )?;
        }
        if field(line, "playing=")? == "true" {
            let salt = field(line, "salt=")?
                .strip_prefix("Some(")
                .and_then(|v| v.strip_suffix(')'))
                .ok_or("Missing salt")?
                .parse::<u8>()?;
            let stamp = field(line, "qpc_100ns=")?.parse::<u64>()?;
            require(
                field(line, "publication=")? == "Ready" && *fx.salt.get_or_insert(salt) == salt,
                "Unverified effect or changed salt",
            )?;
            alignment.observe(line)?;
            if pair(line, "views=[")? == ["true"; 2]
                && field(line, "attached=")? == "true"
                && field(line, "override=")? != "None"
                && [pair(line, "requested=[")?, pair(line, "override=Some([")?]
                    .into_iter()
                    .flatten()
                    .all(|v| super::alpha(v).is_ok_and(|a| a == 1.))
            {
                fx.ready.get_or_insert((frame, stamp));
            } else {
                fx.ready = None;
            }
        } else {
            require(fx.salt.is_none(), "Effect stopped without retirement")?;
        }
        Ok(())
    }

    fn register(&mut self, prop: u64, serial: u64, slot: u8, source: u64) -> Result<()> {
        let identity = (serial, slot, source);
        require(
            prop != 0
                && !self.gone.contains(&prop)
                && !self.effects.contains_key(&prop)
                && !self.sources.contains_key(&prop)
                && !self
                    .props
                    .iter()
                    .any(|(&id, &(prior, _, _))| prior == serial && id != prop)
                && *self.props.entry(prop).or_insert(identity) == identity,
            "Duplicate or mismatched prop registration",
        )
    }

    fn source(&mut self, id: u64, root: &str) -> Result<()> {
        require(
            !self.props.contains_key(&id)
                && !self.effects.contains_key(&id)
                && !self
                    .sources
                    .iter()
                    .any(|(&key, value)| value == root && id != key),
            "Ambiguous inventory identity",
        )?;
        let known = self.sources.entry(id).or_insert_with(|| root.into());
        require(
            known == root,
            "One inventory source identifies several scrolls",
        )
    }

    fn retire(&mut self, line: &str, frame: u64) -> Result<()> {
        let serial = field(line, "serial=")?.parse::<u64>()?;
        let slot = field(line, "slot=")?.parse::<u8>()?;
        let id = handle(line, "handle=")?;
        let matched = match field(line, "kind=")? {
            "prop" => {
                self.props
                    .get(&id)
                    .is_some_and(|&(s, i, _)| (s, i) == (serial, slot))
                    && self
                        .models
                        .values()
                        .filter(|m| m.target.serial == serial)
                        .all(|m| m.frame <= frame && (m.effect.id == 0 || m.effect.ended))
            }
            "effect" => self
                .effects
                .get(&id)
                .and_then(|key| self.models.get(key))
                .is_some_and(|m| {
                    m.frame <= frame
                        && m.target.serial == serial
                        && m.target.slot == slot
                        && m.effect.ended
                }),
            _ => false,
        };
        self.retired_at = self.retired_at.max(frame);
        require(
            matched
                && field(line, "status=")? == "Gone"
                && field(line, "submitted=")? == "true"
                && self.gone.insert(id),
            "Missing, duplicate or unconfirmed retirement",
        )
    }

    fn state(&mut self, line: &str, keys: &Expected, reload: bool, frame: u64) -> Result<()> {
        let selected = lanes(line, "selected=")?;
        let resource = lanes(line, "resource=")?;
        let placed = lanes(line, "placed=")?;
        let playing = lanes(line, "playing=")?;
        let handles = lane_array(line, "handles=[", 16)?;
        let sources = lane_array(line, "sources=[", 16)?;
        let serials = lane_array(line, "serials=[", 10)?;
        let roots = field(line, "roots=")?.split(',').collect::<Vec<_>>();
        require(
            roots.len() == 4
                && lanes(line, "requested_fx=")? == selected
                && placed.iter().filter(|&&b| b).count()
                    == field(line, "props=")?.parse::<usize>()?,
            "Inconsistent belt selection",
        )?;
        let mut found = BTreeSet::new();
        let mut confirmed = Vec::new();
        for i in 0..4 {
            let root = roots[i];
            let (source, prop, serial) = (sources[i], handles[i], serials[i]);
            require(
                (!resource[i] || selected[i])
                    && (!placed[i] || resource[i])
                    && (!playing[i] || placed[i]),
                "Impossible belt mask",
            )?;
            if !selected[i] {
                require(
                    root == "-" && (source, prop, serial) == (0, 0, 0),
                    "Inactive lane has an identity",
                )?;
                continue;
            }
            require(
                keys.contains_key(root)
                    && found.insert(root)
                    && (root == ORIGINAL || !reload && self.baseline.is_some())
                    && source != 0
                    && source != self.actor
                    && prop != source
                    && (prop == 0) == (serial == 0),
                "Invalid, unexpected or duplicate belt root",
            )?;
            self.source(source, root)?;
            if prop != 0 {
                self.register(prop, serial, i as u8, source)?;
            }
            if !resource[i] {
                continue;
            }
            let m = self
                .models
                .range((serial, 0)..=(serial, u64::MAX))
                .next_back()
                .map(|(_, m)| m)
                .ok_or("Missing model publication")?;
            require(
                m.target.slot as usize == i
                    && m.root == root
                    && m.source == source
                    && m.target.prop == prop
                    && m.frame <= frame,
                "Mismatched belt model",
            )?;
            if !playing[i] {
                continue;
            }
            let fx = &m.effect;
            let (ready, qpc) = fx
                .ready
                .ok_or("Belt claims playback before a confirmed pose")?;
            require(
                ready <= frame && !fx.ended && !self.gone.contains(&fx.id),
                "Inactive or stale halo",
            )?;
            confirmed.push(json!({"slot":i,"root":root,"source":format!("{source:x}"),"serial":serial,
                "prop":format!("{prop:x}"),"model_generation":m.target.model,"model":format!("{:x}",m.model),
                "generation":format!("{:x}",m.generation),"key":m.key,"effect":format!("{:x}",fx.id),
                "salt":fx.salt,"ready_frame":ready,"ready_qpc_100ns":qpc}));
        }
        if !found.is_empty() && confirmed.len() == found.len() {
            let ready = json!({"frame":frame,"actor":format!("{:x}",self.actor),"slots":confirmed});
            if found.len() == 1 && found.contains(ORIGINAL) {
                self.baseline.get_or_insert(ready);
            } else if found.len() == keys.len() && !reload {
                self.group.get_or_insert(ready);
            }
        }
        Ok(())
    }
}

fn validate(story: &Value, logs: &[String]) -> Result<Value> {
    let keys = expected(story)?;
    let stamp = &story["armed"];
    let renderer = match stamp["image"].as_str() {
        Some("bg3_dx11.exe") => "DX11",
        Some("bg3.exe") => "Vulkan",
        _ => return Err("Unsupported image".into()),
    };
    let pid = stamp["pid"].as_u64().unwrap();
    let sha = stamp["sha256"].as_str().unwrap();
    let counts = segments(logs.iter().map(|s| s.as_bytes()).collect(), Mode::Steady)?;
    let mut worlds = BTreeMap::<u64, World>::new();
    let mut alignment = Alignment::default();
    let mut verified = false;
    let mut active = 0u64;
    let mut closed = false;
    for (n, line) in logs.iter().flat_map(|s| s.lines()).enumerate() {
        if n == 0 {
            let (journal_pid, nanos) = field(line, "run=")?
                .split_once('-')
                .ok_or("Missing journal identity")?;
            const FILETIME_EPOCH: u64 = 116_444_736_000_000_000;
            let born = stamp["born"].as_u64().unwrap();
            require(
                line.contains(" Journal run=")
                    && journal_pid.parse::<u64>()? == pid
                    && born > FILETIME_EPOCH
                    && born - FILETIME_EPOCH <= nanos.parse::<u64>()? / 100,
                "Journal precedes process creation or has a different PID",
            )?;
        }
        require(!closed, "Trailing data after journal shutdown")?;
        if line.ends_with(" Journal closed") {
            closed = true;
            continue;
        }
        if line.contains(" Visible Equipment ") {
            require(
                !verified
                    && line.contains(&format!(" / {renderer} / {sha} / pid={pid}"))
                    && field(line, "pid=")?.parse::<u64>()? == pid,
                "Client process or renderer mismatch",
            )?;
            verified = true;
            continue;
        }
        if line.contains(" Belt ") && line.contains("log budget reached") {
            return Err("Incomplete belt log".into());
        }
        if line.contains(" Campaign sample ") {
            let world = field(line, "world=")?.parse::<u64>()?;
            require(
                verified && world > 0 && world >= active,
                "Unexpected campaign sample",
            )?;
            active = world;
            if line.contains(" host=true native=true equal=true") {
                worlds.entry(active).or_default().campaign = true;
            }
            continue;
        }
        if line.contains(" Frame ") && line.contains(&format!(" actor {HERO} World ")) {
            worlds.entry(active).or_default().hero = true;
            continue;
        }
        if ![
            " Belt state ",
            " Belt model ",
            " FX pose ",
            " FX end ",
            " Belt retired ",
            " Belt lifetime ",
        ]
        .iter()
        .any(|s| line.contains(s))
        {
            continue;
        }
        let world = field(line, "world=")?.parse::<u64>()?;
        require(
            verified && world == active && world > 0,
            "Mixed or unidentified worlds",
        )?;
        let reload = worlds
            .first_key_value()
            .is_some_and(|(&first, _)| first != world);
        worlds
            .entry(world)
            .or_default()
            .observe(line, &keys, reload, &mut alignment)
            .map_err(|e| format!("Scroll log line {}: {e}", n + 1))?;
    }
    require(
        story["observed_shutdown"] != true || closed,
        "Missing journal shutdown",
    )?;
    require(
        worlds.len() == 2
            && worlds
                .values()
                .all(|w| w.campaign && w.hero && w.baseline.is_some()),
        "Expected two confirmed worlds, each with Revivify playing",
    )?;
    let (&initial, old) = worlds.first_key_value().unwrap();
    let (&restored, new) = worlds.last_key_value().unwrap();
    require(
        old.group.is_some()
            && old.released.is_some()
            && old
                .models
                .values()
                .all(|m| m.effect.id == 0 || m.effect.ended)
            && new.sources.len() == 1
            && new.models.values().all(|m| m.root == ORIGINAL),
        "Missing full scroll group, F8 retirement or restored inventory",
    )?;
    Ok(
        json!({"verified":"scrolls","selector":story["scrolls"]["selector"],"armed":stamp,
        "original_world":initial,"baseline":old.baseline,"group":old.group,"poses":counts.poses,
        "alignment":{"matched_playing_rows":alignment.matched,
        "max_target_to_actual_mm":alignment.max_target_to_actual_mm,
        "max_support_drift_mm":alignment.max_support_drift_mm},
        "released":{"frame":old.released,"props":old.props.len(),"effects":old.effects.len(),"pending":0},
        "restored_world":restored,"restored":new.baseline}),
    )
}

pub(super) fn run(mut args: impl Iterator<Item = OsString>) -> Result<()> {
    let report = read(args.next().ok_or("Expected story-catalog scrolls JSON")?)?;
    let story: Value = serde_json::from_str(report.trim_start_matches('\u{feff}'))?;
    let logs = args.map(read).collect::<Result<Vec<_>>>()?;
    println!(
        "{}",
        serde_json::to_string_pretty(&validate(&story, &logs)?)?
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fmt::Write;

    fn fixture(selector: usize) -> (Value, String) {
        let mut added = vec![];
        let mut items = vec![(ORIGINAL.to_owned(), REVIVIFY.to_owned())];
        for (i, (role, school)) in GROUPS[selector - 1].iter().enumerate() {
            let root = format!("ab000000-0000-0000-0000-{i:012x}");
            let instance = format!("cd000000-0000-0000-0000-{i:012x}");
            added.push(json!({"role":role,"template":root,"instance":instance}));
            items.push((root, format!("VE_ScrollHalo_{school}")));
        }
        let sha = "a".repeat(64);
        let story = json!({"verified":"scrolls","armed":{"pid":42,"born":134420474825055535u64,"image":"bg3_dx11.exe","build":27290467,"sha256":sha,"session":"b".repeat(32)},
            "generations":2,"gameplay_samples":2,"reload_observed":true,"initial_items":17,
            "scrolls":{"ready":false,"restored":true,"world":2,"selector":selector,"added":added}});
        let mut log = format!(
            "0 Journal run=42-1797573885177216400 segment=1\n1 Visible Equipment {} / DX11 / {sha} / pid=42\n",
            env!("CARGO_PKG_VERSION")
        );
        let mut tick = 1;
        for world in [1, 3] {
            writeln!(log,"1 Campaign sample world={world} frame=1 host=true native=true equal=true\n1 Frame 1 actor {HERO} World Ranged").unwrap();
            let mut roots = ["-"; 4];
            let mut targets = vec![];
            let mut handles = [0; 4];
            let mut sources = [0; 4];
            let mut serials = [0; 4];
            for (i, (root, key)) in
                items
                    .iter()
                    .enumerate()
                    .take(if world == 1 { items.len() } else { 1 })
            {
                let id = 50 + i;
                let serial = i + 1;
                roots[i] = root;
                handles[i] = 20 + i;
                sources[i] = 30 + i;
                serials[i] = serial;
                let target = format!(
                    "world={world} owner=11 actor=11 view=World slot={i} serial={serial} prop={:x} model_generation=1",
                    handles[i]
                );
                writeln!(log,"1 Belt model frame=2 {target} item={root} type=Scroll key={key} source={:x} model=9{i} skeleton=a generation=6{i} attached=false",sources[i]).unwrap();
                for (seq,stage) in ["salt=None publication=Unknown actual=None override=None playing=false issued=true",
                    "salt=Some(3) publication=Ready actual=Some([1, 2, 3]) override=Some([1, 1]) playing=true issued=false"].iter().enumerate(){
                    tick+=1;
                    writeln!(log,"1 FX pose frame={} {target} seq={} quiet=0 throttled=0 limited=0 peak_mm=0 reason=state qpc_100ns={tick} item={root} id={id:x} key={key} views=[true, true] attached=true actor_alpha=[Absent, Absent] prop_alpha=[Absent, Absent] requested=[1, 1] target=[1, 2, 2.9990234375] emitter=Some([1, 2, 3]) drift_mm=[3, -4, 0] {stage}",2+seq,1+seq).unwrap();
                }
                targets.push(target);
                let bits = format!("{:04b}", 16 - (1 << (4 - serial)));
                writeln!(log,"1 Belt state world={world} frame=4 actor=11 owner=11 view=World selected={bits} resource={bits} placed={bits} props={serial} requested_fx={bits} playing={bits} roots={} handles={handles:x?} sources={sources:x?} serials={serials:?}",roots.join(",")).unwrap();
            }
            if world == 1 {
                let count = targets.len();
                for (i, target) in targets.iter().enumerate() {
                    writeln!(
                        log,
                        "1 FX end frame=7 {target} seq=2 quiet=0 throttled=0 limited=0 peak_mm=0"
                    )
                    .unwrap();
                    for (kind, h) in [("effect", 50 + i), ("prop", handles[i])] {
                        writeln!(log,"1 Belt retired world=1 frame=8 actor=11 owner=11 slot={i} serial={} kind={kind} handle={h:x} submitted=true status=Gone",i+1).unwrap();
                    }
                }
                writeln!(log,"1 Belt lifetime world=1 frame=8 registered={count}/{count} submitted={count}/{count} gone={count}/{count} pending=0 replaced=0/0").unwrap();
            }
        }
        (story, log)
    }

    #[test]
    fn three_selectors_restore_the_original_in_an_independent_world() {
        let mut keys = BTreeSet::new();
        for selector in 1..=3 {
            let (story, log) = fixture(selector);
            let report = validate(&story, &[log]).unwrap();
            let slots = report["group"]["slots"].as_array().unwrap();
            assert_eq!(slots.len(), if selector < 3 { 4 } else { 3 });
            for slot in slots {
                keys.insert(slot["key"].as_str().unwrap().to_owned());
            }
            assert_eq!(report["released"]["effects"], slots.len());
            assert_eq!(report["alignment"]["matched_playing_rows"], slots.len() + 1);
            assert_eq!(report["alignment"]["max_target_to_actual_mm"], 0.9765625);
            assert_eq!(report["alignment"]["max_support_drift_mm"], 5.);
            assert_eq!(report["restored"]["slots"][0]["key"], REVIVIFY);
        }
        assert_eq!(keys.len(), 9);
    }

    #[test]
    fn playback_requires_the_position_requested_for_that_pose() {
        let (story, log) = fixture(1);
        for (from, to) in [
            ("actual=Some([1, 2, 3])", "actual=Some([1, 2, 3.5])"),
            ("emitter=Some([1, 2, 3])", "emitter=None"),
            ("emitter=Some([1, 2, 3])", "emitter=Some([1, NaN, 3])"),
            ("target=[1, 2, 2.9990234375]", "target=[1, NaN, 3]"),
            ("drift_mm=[3, -4, 0]", "drift_mm=[3, -4]"),
            ("drift_mm=[3, -4, 0]", "drift_mm=[3, -4, inf]"),
        ] {
            let broken = log.replace(from, to);
            assert_ne!(broken, log);
            assert!(validate(&story, &[broken]).is_err(), "accepted {to}");
        }
    }

    #[test]
    fn a_closed_view_invalidates_earlier_full_opacity_before_the_group_is_ready() {
        let (story, log) = fixture(1);
        let pose = log
            .lines()
            .find(|line| line.contains("slot=0 ") && line.contains("playing=true"))
            .unwrap();
        let end = log.lines().find(|line| line.contains(" FX end ")).unwrap();
        let with_pose = |extra: &str| {
            let log = log.replacen(pose, &format!("{pose}\n{extra}"), 1).replacen(
                end,
                &end.replace("seq=2", "seq=3"),
                1,
            );
            validate(&story, &[log])
        };
        let next = pose.replace("seq=2", "seq=3");
        with_pose(&next).unwrap();
        let partial = next
            .replace("views=[true, true]", "views=[true, false]")
            .replace("[1, 1]", "[1, 0]");
        assert!(with_pose(&partial).is_err());
    }

    #[test]
    fn different_sessions_incomplete_playback_duplicate_bindings_and_stale_retirement_fail() {
        let (story, log) = fixture(1);
        for (from, to) in [
            ("pid=42", "pid=43"),
            ("run=42-1797573885177216400", "run=42-9"),
            ("actual=Some([1, 2, 3])", "actual=Some([1, NaN, 3])"),
            ("retired world=1 frame=8", "retired world=1 frame=6"),
            ("lifetime world=1 frame=8", "lifetime world=1 frame=4"),
            ("model=90", "model=0"),
            ("serial=2", "serial=1"),
            ("id=33", "id=32"),
            ("model_generation=1", "model_generation=2"),
            ("type=Scroll", "type=Book"),
            ("key=VE_ScrollHalo_Evocation", "key=VE_ScrollHalo_Illusion"),
            ("status=Gone", "status=Replaced"),
            ("pending=0", "pending=1"),
            ("source=1f", "source=1e"),
            ("FX end", "missing end"),
            ("playing=1111", "playing=1101"),
            ("playing=true", "playing=false"),
            ("host=true native=true", "host=false native=true"),
            ("publication=Ready", "publication=Loading"),
        ] {
            let broken = log.replacen(from, to, 1);
            assert_ne!(broken, log, "{from}");
            assert!(
                validate(&story, &[broken]).is_err(),
                "accepted {from} -> {to}"
            );
        }
        let mut duplicate = story.clone();
        duplicate["scrolls"]["added"][1]["instance"] =
            story["scrolls"]["added"][0]["instance"].clone();
        assert!(validate(&duplicate, std::slice::from_ref(&log)).is_err());
        let end = log.split_once("1 Campaign sample world=3").unwrap().0;
        assert!(validate(&story, &[end.into()]).is_err());
    }
}
