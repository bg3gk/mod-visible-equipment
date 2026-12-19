//! Match a cinematic subject to a world placement on the same inventory owner.
//! Only a retained pose or an unbroken sequence bounded on both sides can
//! establish state at a cut. A command, elapsed time or carry across a gap cannot.
use super::{
    Mode, Object, Readback, Resource, Result, Target, alpha, field, handle, pair, read, segments,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
};

fn hex(id: u64) -> String {
    format!("{id:x}")
}

#[derive(Clone, Copy)]
struct Camera {
    eligible: bool,
    actor: Readback,
    prop: Readback,
    native: Readback,
    request: f32,
    applied: Option<f32>,
}
impl Camera {
    fn read(line: &str, index: usize) -> Result<Self> {
        let fx = pair(line, "fx_alpha=[")?[index];
        let native = match fx {
            "None" => Readback::Unknown,
            _ if fx.starts_with("Some(") => Readback::Value(alpha(
                fx[5..].strip_suffix(')').ok_or("Invalid native opacity")?,
            )?),
            _ => Readback::read(fx, Mode::Timeline)?,
        };
        Ok(Self {
            eligible: pair(line, "views=[")?[index].parse()?,
            actor: Readback::read(pair(line, "actor_alpha=[")?[index], Mode::Timeline)?,
            prop: Readback::read(pair(line, "prop_alpha=[")?[index], Mode::Timeline)?,
            native,
            request: alpha(pair(line, "requested=[")?[index])?,
            applied: if field(line, "override=")? == "None" {
                None
            } else {
                Some(alpha(pair(line, "override=Some([")?[index])?)
            },
        })
    }
    fn confirmed(self) -> bool {
        self.actor != Readback::Unknown
            && self.applied == Some(self.request)
            && self.prop.effective() == Some(self.request)
    }
    fn partial(self) -> bool {
        self.request > 0. && self.request < 1.
    }
    fn report(self) -> Value {
        json!({"eligible":self.eligible,"actor":self.actor.measured(),"actor_absent":self.actor==Readback::Absent,
            "prop":self.prop.measured(),"prop_absent":self.prop==Readback::Absent,"native_fx":self.native.measured(),
            "native_fx_absent":self.native==Readback::Absent,"requested":self.request,"override":self.applied})
    }
}

struct Pose {
    frame: u64,
    through: u64,
    effect: u64,
    emitter: Option<[f32; 3]>,
    actual: Option<[f32; 3]>,
    displays: [Option<u64>; 2],
    playing: bool,
    stamp: u64,
    state: bool,
    cameras: [Camera; 2],
}
impl Pose {
    fn report(&self) -> Value {
        json!({"frame":self.frame,"qpc_100ns":self.stamp,"through":self.through,"playing":self.playing,
            "effect":hex(self.effect),"emitter":self.emitter,"actual":self.actual,
            "prop_visual":self.displays[0].map(hex),"fx_visual":self.displays[1].map(hex),"camera":self.cameras.map(Camera::report)})
    }
    fn displays(line: &str, located: bool) -> Result<[Option<u64>; 2]> {
        if !line.contains(" prop_visual=") && !line.contains(" fx_visual=") {
            return Ok([None, None]);
        }
        let token = |key| -> Result<Option<u64>> {
            let id = u64::from_str_radix(field(line, key)?, 16)?;
            Ok((id != 0).then_some(id))
        };
        let pair = [token("prop_visual=")?, token("fx_visual=")?];
        if pair[1].is_some() != located {
            return Err("Effect position and renderer token disagree".into());
        }
        Ok(pair)
    }
}
struct Model<'a> {
    frame: u64,
    item: &'a str,
    key: &'a str,
    source: u64,
    token: u64,
}
#[derive(Default)]
struct Track<'a> {
    model: Option<Model<'a>>,
    item: Option<(&'a str, &'a str)>,
    poses: Vec<Pose>,
    ended: bool,
    resumes: usize,
    seq: u64,
}
impl<'a> Track<'a> {
    fn record(&mut self, line: &'a str) -> Result<()> {
        let frame = field(line, "frame=")?.parse::<u64>()?;
        let model = line.contains(" Belt model ");
        let pose = line.contains(" FX pose ");
        if self.ended {
            // The same physical placement can return from a direct role.
            // An end closes that sequence even if the emitter was retained.
            if !pose || field(line, "seq=")? != "1" || field(line, "reason=")? != "state" {
                return Err("Missing first sample after FX end".into());
            }
            self.seq = 0;
            self.resumes += 1;
        }
        if model || pose {
            let item = (field(line, "item=")?, field(line, "key=")?);
            if self.item.get_or_insert(item) != &item {
                return Err("Item or effect changed on a live model".into());
            }
            if model {
                if self.model.is_some() || !self.poses.is_empty() {
                    return Err("Duplicate or late model identity".into());
                }
                self.model = Some(Model {
                    frame,
                    item: item.0,
                    key: item.1,
                    source: handle(line, "source=")?,
                    token: handle(line, "model=")?,
                });
                return Ok(());
            }
        }
        self.ended = line.contains(" FX end ");
        // segments() already checked the complete skip counters against seq.
        let seq = field(line, "seq=")?.parse::<u64>()?;
        let skipped = seq
            .checked_sub(self.seq)
            .and_then(|d| d.checked_sub(u64::from(pose)))
            .ok_or("Invalid sequence")?;
        self.seq = seq;
        if let Some(last) = self.poses.last_mut() {
            if pose && last.through >= frame {
                return Err("Ambiguous observations within a frame".into());
            }
            // Count and end use the last observed frame, not the next frame.
            if frame
                .checked_sub(last.through)
                .and_then(|d| d.checked_sub(u64::from(pose)))
                == Some(skipped)
            {
                last.through += skipped;
            }
        }
        if pose {
            let actual = super::position(line, " actual=")?;
            self.poses.push(Pose {
                frame,
                through: frame,
                effect: handle(line, "id=")?,
                emitter: super::position(line, " emitter=")?,
                actual,
                displays: Pose::displays(line, actual.is_some())?,
                playing: field(line, "playing=")?.parse()?,
                stamp: field(line, "qpc_100ns=")?.parse()?,
                state: field(line, "reason=")? == "state",
                cameras: [Camera::read(line, 0)?, Camera::read(line, 1)?],
            })
        }
        Ok(())
    }
    fn at(&self, frame: u64) -> Option<&Pose> {
        let i = self.poses.partition_point(|p| p.frame <= frame);
        self.poses
            .get(i.checked_sub(1)?)
            .filter(|p| p.through >= frame)
    }
}

#[derive(Default)]
struct Phases {
    requests: Vec<Value>,
    waiting: BTreeMap<(u64, u64, u8), (usize, Target)>,
    budget_hits: usize,
}
impl Phases {
    fn request(
        &mut self,
        line: &str,
        key: SceneKey,
        frame: u64,
        tracks: &BTreeMap<Target, Track>,
    ) -> Result<()> {
        if !line.contains(" phase_request=") {
            return Ok(());
        }
        self.group(line, key, frame, tracks, false)?;
        if line.contains(" copy_request=") || line.contains(" copy_slots=") {
            self.group(line, key, frame, tracks, true)?;
        }
        Ok(())
    }
    fn group(
        &mut self,
        line: &str,
        key: SceneKey,
        frame: u64,
        tracks: &BTreeMap<Target, Track>,
        copy: bool,
    ) -> Result<()> {
        let (world, actor, owner) = key;
        let (request, lanes, view, subject) = if copy {
            ("copy_request=", "copy_slots=", "Timeline", actor)
        } else {
            ("phase_request=", "phase_slots=", "World", owner)
        };
        let id = field(line, request)?.parse::<usize>()?;
        let slots = field(line, lanes)?;
        if slots.len() != 4 || !slots.bytes().all(|b| matches!(b, b'0' | b'1')) {
            return Err("Invalid phase lanes".into());
        }
        if id == 0 {
            if slots != "0000" {
                self.budget_hits += 1;
                self.waiting.retain(|&(w, displayed, slot), _| {
                    w != world || displayed != subject || slots.as_bytes()[slot as usize] == b'0'
                });
            }
            return Ok(());
        }
        if owner == 0 || actor == owner || id != self.requests.len() + 1 || slots == "0000" {
            return Err("Out-of-order or empty phase request".into());
        }
        let original = field(line, "phase_request=")?.parse::<usize>()?;
        if copy
            && (original == 0
                || field(line, "visible=")? != "true"
                || field(line, "weapons=")? != "true")
        {
            return Err("Unpaired or hidden Timeline request".into());
        }
        for (slot, flag) in slots.bytes().enumerate() {
            if flag == b'0' {
                continue;
            }
            let mut candidates = tracks.iter().filter(|(t, b)| {
                t.view == view
                    && t.world == world
                    && t.actor == subject
                    && t.owner == owner
                    && t.slot as usize == slot
                    && !b.ended
                    && !b.poses.is_empty()
            });
            let (t, b) = candidates.next().ok_or("Missing placement for phase")?;
            if candidates.next().is_some() {
                return Err("Ambiguous placement for phase".into());
            }
            if copy && b.poses.last().is_none_or(|p| !p.playing) {
                return Err("Timeline effect is not playing".into());
            }
            self.waiting
                .insert((world, subject, t.slot), (id, t.clone()));
        }
        self.requests.push(json!({"request":id,"world_request":original,"view":view,"world":world,"actor":hex(actor),"owner":hex(owner),"scene":scene_row(line,frame)?,
            "requested":slots,"samples":[null,null,null,null],"received":0,"complete":false}));
        Ok(())
    }

    fn end(&mut self, t: &Target) {
        let key = (t.world, t.actor, t.slot);
        if self
            .waiting
            .get(&key)
            .is_some_and(|(_, expected)| expected == t)
        {
            self.waiting.remove(&key);
        }
    }

    fn receive(&mut self, line: &str, t: &Target, p: &Pose) -> Result<()> {
        let ticket = line
            .contains(" phase_request=")
            .then(|| -> Result<usize> {
                field(line, "phase_request=")?
                    .parse::<usize>()
                    .map_err(Into::into)
            })
            .transpose()?;
        let Some((id, expected)) = self.waiting.remove(&(t.world, t.actor, t.slot)) else {
            return if ticket.is_none() {
                Ok(())
            } else {
                Err("Unrequested phase response".into())
            };
        };
        if &expected != t && ticket.is_none() {
            return Ok(());
        }
        if &expected != t || ticket != Some(id) || field(line, "reason=")? == "motion" {
            return Err("Stale or skipped phase response".into());
        }
        let request = &mut self.requests[id - 1];
        let age = p
            .frame
            .checked_sub(request["scene"]["frame"].as_u64().unwrap())
            .ok_or("Phase response before its event")?;
        request["samples"][t.slot as usize] =
            json!({"target":identity(t),"age_frames":age,"pose":p.report()});
        let n = request["received"].as_u64().unwrap() + 1;
        request["received"] = json!(n);
        request["complete"] =
            json!(n as usize == request["requested"].as_str().unwrap().matches('1').count());
        Ok(())
    }
}

type SceneKey = (u64, u64, u64);
#[derive(Default)]
struct Journal<'a> {
    tracks: BTreeMap<Target, Track<'a>>,
    scenes: BTreeMap<SceneKey, BTreeMap<u64, &'a str>>,
    events: Vec<Value>,
    phases: Phases,
    model_limited: bool,
    belt_limited: bool,
    gone: BTreeMap<Resource, u64>,
}
impl<'a> Journal<'a> {
    fn collect(logs: &'a [String]) -> Result<Self> {
        let mut journal = Self::default();
        let mut world = None;
        for line in logs.iter().flat_map(|s| s.lines()) {
            if line.contains(" Belt model log budget reached") {
                journal.model_limited = true
            } else if line.contains(" Belt state log budget reached") {
                journal.belt_limited = true
            } else if line.contains(" Campaign sample ") {
                world = Some(field(line, "world=")?.parse()?);
            } else if line.contains(" Campaign leave ") {
                world = None;
            } else if line.contains(" FX scene ") && field(line, "view=")? == "Timeline" {
                let stamp = if line.contains(" world=") {
                    Some(field(line, "world=")?.parse()?)
                } else {
                    world
                };
                if let Some(w) = stamp {
                    // An unbound crowd actor has no inventory owner.
                    let owner = if field(line, "owner=")? == "0" {
                        0
                    } else {
                        handle(line, "owner=")?
                    };
                    let key = (w, handle(line, "actor=")?, owner);
                    let frame = field(line, "frame=")?.parse()?;
                    journal.phases.request(line, key, frame, &journal.tracks)?;
                    journal.scenes.entry(key).or_default().insert(frame, line);
                    journal.events.push(json!({"world":w,"actor":hex(key.1),"owner":hex(key.2),"scene":scene_row(line,frame)?}));
                }
            } else if line.contains(" Belt state ") && field(line, "view=")? == "Timeline" {
                let w = field(line, "world=")?.parse::<u64>()?;
                let frame = field(line, "frame=")?.parse::<u64>()?;
                let (actor, owner) = (handle(line, "actor=")?, handle(line, "owner=")?);
                let mut belt = json!({"frame":frame});
                for key in [
                    "selected=",
                    "resource=",
                    "placed=",
                    "requested_fx=",
                    "playing=",
                ] {
                    let mask = field(line, key)?;
                    if mask.len() != 4 || !mask.bytes().all(|b| matches!(b, b'0' | b'1')) {
                        return Err("Invalid belt status lanes".into());
                    }
                    belt[key.trim_end_matches('=')] = json!(mask);
                }
                journal
                    .events
                    .push(json!({"world":w,"actor":hex(actor),"owner":hex(owner),"belt":belt}));
            } else if line.contains(" Belt retired ") && field(line, "status=")? == "Gone" {
                let key = Resource::retired(line)?;
                let frame = field(line, "frame=")?.parse()?;
                journal.gone.insert(key, frame);
            } else if line.contains(" Belt model ") && line.contains(" world=")
                || [" FX pose ", " FX count ", " FX end "]
                    .iter()
                    .any(|needle| line.contains(needle))
            {
                let target = Target::read(line)?;
                if !matches!(target.view.as_str(), "World" | "Timeline") {
                    if line.contains(" phase_request=") {
                        return Err("Non-original phase response".into());
                    }
                    continue;
                }
                let b = journal.tracks.entry(target.clone()).or_default();
                b.record(line)?;
                if line.contains(" FX pose ") {
                    journal
                        .phases
                        .receive(line, &target, b.poses.last().unwrap())?;
                } else if b.ended {
                    journal.phases.end(&target);
                }
            }
        }
        Ok(journal)
    }

    fn gone(&self, t: &Target, object: Object, last: u64) -> Result<Option<u64>> {
        let frame = self.gone.get(&t.resource(object)).copied();
        if frame.is_some_and(|f| f < last) {
            return Err("Observation after physical retirement".into());
        }
        Ok(frame)
    }
}

#[derive(Default)]
struct Coverage {
    poses: usize,
    eligible: usize,
    actor: usize,
    prop: usize,
    unknown_actors: usize,
    unknown_props: usize,
    native: usize,
    absent: usize,
    applied: usize,
    actor_zero: usize,
    prop_zero: usize,
    native_zero: usize,
    override_zero: usize,
    hidden: usize,
    partial: usize,
}
impl Coverage {
    fn observe(&mut self, c: Camera, playing: bool) {
        self.poses += 1;
        self.eligible += usize::from(c.eligible);
        self.actor += usize::from(c.actor.measured().is_some());
        self.prop += usize::from(c.prop.measured().is_some());
        self.unknown_actors += usize::from(c.actor == Readback::Unknown);
        self.unknown_props += usize::from(c.prop == Readback::Unknown);
        self.native += usize::from(c.native.measured().is_some());
        self.absent += usize::from(c.native == Readback::Absent);
        self.applied += usize::from(c.applied.is_some());
        self.actor_zero += usize::from(c.actor == Readback::Value(0.));
        self.prop_zero += usize::from(c.prop == Readback::Value(0.));
        self.native_zero += usize::from(c.native == Readback::Value(0.));
        self.override_zero += usize::from(c.applied == Some(0.));
        if playing && c.confirmed() {
            self.hidden += usize::from(c.request == 0.);
            self.partial += usize::from(c.partial());
        }
    }
    fn report(&self) -> Value {
        json!({"poses":self.poses,"eligible":self.eligible,"actor_values":self.actor,
            "actor_unknown":self.unknown_actors,"prop_unknown":self.unknown_props,
            "actor_absent":self.poses-self.actor-self.unknown_actors,
            "prop_absent":self.poses-self.prop-self.unknown_props,
            "actor_zero":self.actor_zero,"prop_zero":self.prop_zero,
            "native_fx_zero":self.native_zero,"override_zero":self.override_zero,
            "prop_values":self.prop,"native_fx_values":self.native,"native_fx_absent":self.absent,"native_fx_unknown":self.poses-self.native-self.absent,"overrides":self.applied,
            "playing_hidden":self.hidden,"playing_partial":self.partial})
    }
}

fn scene(journal: &Journal, t: &Target, frame: u64) -> Result<Value> {
    let Some((last, line)) = journal
        .scenes
        .get(&(t.world, t.actor, t.owner))
        .and_then(|map| map.range(..=frame).next_back())
    else {
        return Ok(Value::Null);
    };
    scene_row(line, *last)
}
fn scene_row(line: &str, last: u64) -> Result<Value> {
    let weapons = field(line, "weapons=")?.parse::<bool>()?;
    let mut scene = json!({
        "frame": last,
        "weapons": weapons,
        "role": field(line, "role=")?,
        "instance": field(line, "instance=")?,
        "phase": field(line, "phase=")?.parse::<i32>()?,
        "visible": field(line, "visible=")?.parse::<bool>()?,
        "attached": field(line, "attached=")?.parse::<bool>()?
    });
    let mut words = line
        .split_ascii_whitespace()
        .filter_map(|part| part.strip_prefix("preview_word="));
    if let Some(raw) = words.next() {
        let word = match raw {
            "unknown" => None,
            _ => Some(raw.parse::<u32>()?),
        };
        if words.next().is_some() || weapons != word.is_some_and(|v| v & 2 != 0) {
            return Err("Ambiguous or inconsistent Timeline preview word".into());
        }
        scene["preview_word"] = json!(word);
    }
    Ok(scene)
}

fn identity(t: &Target) -> Value {
    json!({"world":t.world,"owner":hex(t.owner),"actor":hex(t.actor),"slot":t.slot,
        "serial":t.serial,"model_generation":t.model,"prop":hex(t.prop)})
}

fn source(left: &Track, right: &Track) -> Result<Value> {
    let (Some(a), Some(b)) = (&left.model, &right.model) else {
        return Ok(Value::Null);
    };
    if (a.source, a.item, a.key) != (b.source, b.item, b.key) {
        return Err(
            "Placement source, template or effect differs between original and copy".into(),
        );
    }
    Ok(json!({"handle":hex(a.source),"item":a.item,"effect":a.key,
        "original_model":hex(a.token),"copy_model":hex(b.token)}))
}

#[derive(Default)]
struct Comparison {
    direct: usize,
    inferred: usize,
    unknown: usize,
    missing_source: usize,
    hidden_original: [[usize; 2]; 2],
    partial: [[usize; 2]; 2],
    pairs: Vec<Value>,
}

impl Comparison {
    fn compare(
        &mut self,
        journal: &Journal,
        original: (&Target, &Track),
        copy: (&Target, &Track),
    ) -> Result<()> {
        let (o, a) = original;
        let (t, b) = copy;
        let frames = a
            .poses
            .iter()
            .chain(&b.poses)
            .map(|p| p.frame)
            .collect::<BTreeSet<_>>();
        let mut transitions = vec![];
        let mut matched = false;
        for f in frames {
            let (Some(left), Some(right)) = (a.at(f), b.at(f)) else {
                continue;
            };
            let direct = left.frame == right.frame;
            self.direct += usize::from(direct);
            self.inferred += usize::from(!direct);
            let state = left.frame == f && left.state || right.frame == f && right.state;
            let sourced = a.model.is_some() && b.model.is_some();
            let mut status = ["pending"; 2];
            for (i, entry) in status.iter_mut().enumerate() {
                let (x, y) = (left.cameras[i], right.cameras[i]);
                if !left.playing || !right.playing || !x.confirmed() || !y.confirmed() {
                    continue;
                }
                *entry = if x.partial() || y.partial() {
                    self.partial[i][usize::from(!direct)] += usize::from(sourced);
                    "partial"
                } else if x.request == 0. && y.request > 0. {
                    self.hidden_original[i][usize::from(!direct)] += usize::from(sourced);
                    "original_zero"
                } else if x.request > 0. && y.request == 0. {
                    "copy_zero"
                } else if x.request == 0. {
                    "both_zero"
                } else {
                    "both_full"
                };
            }
            if state || !matched {
                transitions.push(json!({"frame":f,"direct":direct,"camera":status,
                    "original":left.report(),"copy":right.report(),"last_scene":scene(journal,t,f)?}));
            }
            matched = true;
        }
        if matched {
            let src = source(a, b)?;
            self.missing_source += usize::from(src.is_null());
            self.pairs
                .push(json!({"original":identity(o),"copy":identity(t),
                "source":src,"transitions":transitions}));
        }
        Ok(())
    }
}

// Registration and object identity survive accounted skips. Motion does not.
// Compare positions only on direct observations from the same world and frame.
fn resources(journal: &Journal) -> Result<Value> {
    #[derive(PartialOrd, Ord, PartialEq, Eq)]
    enum Key {
        Registration(u64),
        Entity(u64),
        Model(u64),
    }
    let mut spans = BTreeMap::new();
    let mut positions = BTreeMap::new();
    let mut displays = BTreeSet::new();
    let mut display_pairs = BTreeMap::new();
    let mut playing = 0;
    let mut located = 0;
    let mut matched = 0;
    let mut effects = BTreeSet::new();
    let mut props = BTreeSet::new();
    let mut models = BTreeSet::new();
    let mut without_model = 0;
    for (t, b) in &journal.tracks {
        if b.poses.is_empty() {
            continue;
        }
        props.insert((t.world, t.prop));
        if let Some(m) = &b.model {
            models.insert((t.world, m.token));
        } else {
            without_model += 1;
        }
        for p in &b.poses {
            journal.gone(t, Object::Effect(p.effect), p.through)?;
            let mut record = |k| {
                spans
                    .entry((t.world, k))
                    .or_insert_with(Vec::new)
                    .push((p.frame, p.through));
            };
            record(Key::Registration(t.serial));
            record(Key::Entity(t.prop));
            record(Key::Entity(p.effect));
            if let Some(m) = &b.model {
                record(Key::Model(m.token));
            }
            effects.insert((t.world, p.effect));
            // Renderer allocations can be reused in the next frame. The
            // placement token also includes slot and actor so cannot prove
            // that two retained poses used distinct renderer objects.
            for id in p.displays.into_iter().flatten() {
                if !displays.insert((t.world, p.frame, id)) {
                    return Err("Repeated renderer object token in a frame".into());
                }
            }
            if p.playing {
                playing += 1;
                if p.displays.iter().all(Option::is_some) {
                    *display_pairs.entry((t.world, p.frame)).or_insert(0usize) += 1;
                }
                if let Some(pos) = p.actual {
                    located += 1;
                    matched += usize::from(Some(pos) == p.emitter);
                    positions
                        .entry((t.world, p.frame))
                        .or_insert_with(Vec::new)
                        .push(pos);
                }
            }
        }
    }
    for observations in spans.values_mut() {
        observations.sort_unstable();
        if observations.windows(2).any(|pair| pair[0].1 >= pair[1].0) {
            return Err("Concurrent placements share a registration, model or entity".into());
        }
    }
    let mut frames = 0;
    let mut coincident = 0;
    let mut largest = 0;
    for samples in positions.values().filter(|v| v.len() > 1) {
        frames += 1;
        if samples
            .iter()
            .enumerate()
            .any(|(i, p)| samples[..i].contains(p))
        {
            coincident += 1;
        } else {
            largest = largest.max(samples.len());
        }
    }
    Ok(
        json!({"models":models.len(),"props":props.len(),"effects":effects.len(),"placements_without_model":without_model,
        "visual_pairs":display_pairs.values().sum::<usize>(),
        "concurrent_visual_frames":display_pairs.values().filter(|&&n|n>1).count(),
        "largest_visual_group": display_pairs.values().max().copied().unwrap_or_default(),
        "playing_rows":playing,"located_rows":located,"matches_emitter":matched,"concurrent_frames":frames,
        "coincident_frames":coincident,"largest_separated_group":largest}),
    )
}

fn validate(logs: &[String]) -> Result<Value> {
    let counts = segments(logs.iter().map(|s| s.as_bytes()).collect(), Mode::Timeline)?;
    let journal = Journal::collect(logs)?;
    let resources = resources(&journal)?;
    let mut comparison = Comparison::default();
    let mut views: [[Coverage; 2]; 2] = Default::default();
    let mut placements = vec![];
    let mut copies = 0;
    let mut unposed = vec![];
    for (t, b) in &journal.tracks {
        let Some(last) = b.poses.last() else {
            if t.view == "Timeline"
                && let Some(m) = &b.model
                && m.key != "-"
            {
                unposed.push(json!({"target":identity(t),"prepared":m.frame,"item":m.item,"effect":m.key,
                    "source":hex(m.source),"model":hex(m.token),"prop_gone":journal.gone(t,Object::Prop(t.prop),m.frame)?}));
            }
            continue;
        };
        let timeline = t.view == "Timeline";
        let copy = timeline && t.actor != t.owner;
        for p in &b.poses {
            for (counter, camera) in views[usize::from(timeline)].iter_mut().zip(p.cameras) {
                counter.observe(camera, p.playing);
            }
        }
        placements.push(json!({
            "target":identity(t),"view":t.view,"first":b.poses[0].frame,"last":last.through,"ended":b.ended,"resumes":b.resumes,
            "prop_gone":journal.gone(t,Object::Prop(t.prop),last.through)?,
            "last_effect":hex(last.effect),"last_effect_gone":journal.gone(t,Object::Effect(last.effect),last.through)?,
            "first_playing":b.poses.iter().find(|p|p.playing).map(|p|p.frame),
            "original_state":if !timeline {b.poses.iter().filter(|p|p.state).map(|p|p.report()).collect::<Vec<_>>()} else {vec![]},
        }));
        if !copy {
            continue;
        }
        copies += 1;
        let before = comparison.pairs.len();
        for (o, a) in &journal.tracks {
            if o.view == "World"
                && o.actor == t.owner
                && o.owner == t.owner
                && o.world == t.world
                && o.slot == t.slot
            {
                comparison.compare(&journal, (o, a), (t, b))?;
            }
        }
        comparison.unknown += usize::from(before == comparison.pairs.len());
    }
    Ok(json!({
        "frames":{"pose_rows":counts.poses,"ended":counts.ended,"unpublished":counts.unpublished,
            "unknown_publications":counts.unknown_publications,
            "unresolved_playback":counts.unresolved_playback,"effect_changes":counts.effect_changes},
        "camera": ([0,1]).map(|i|json!({"original":views[0][i].report(),"timeline":views[1][i].report(),
            "matched_original_zero":{"direct":comparison.hidden_original[i][0],"inferred":comparison.hidden_original[i][1]},
            "matched_partial":{"direct":comparison.partial[i][0],"inferred":comparison.partial[i][1]}})),
        "resources":resources,"phase_snapshots":journal.phases.requests,"phase_budget_hits":journal.phases.budget_hits,
        "timeline_events":journal.events,"prepared_without_pose":unposed,
        "model_log_limited":journal.model_limited,"belt_log_limited":journal.belt_limited,
        "copy_placements":copies,"without_overlap":comparison.unknown,
        "pairs_without_source":comparison.missing_source,"direct_samples":comparison.direct,
        "inferred_samples":comparison.inferred,"pairs":comparison.pairs,"placements":placements
    }))
}
pub(super) fn run(args: impl Iterator<Item = OsString>) -> Result<()> {
    let logs = args.map(read).collect::<Result<Vec<_>>>()?;
    println!("{}", serde_json::to_string(&validate(&logs)?)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_word_distinguishes_unreported_unavailable_and_clear() -> Result<()> {
        let scene = "role=A instance=B phase=35 visible=true attached=true weapons=false";
        assert!(scene_row(scene, 7)?.get("preview_word").is_none());
        let read = |word: &str| scene_row(&format!("{scene} preview_word={word}"), 7);
        assert_eq!(read("unknown")?.get("preview_word"), Some(&Value::Null));
        assert_eq!(read("0")?["preview_word"], 0);
        assert_eq!(read("4294967293")?["preview_word"], u32::MAX - 2);
        for invalid in ["2", "4294967296", "", "0 preview_word=0"] {
            assert!(read(invalid).is_err());
        }
        let shown = scene.replace("weapons=false", "weapons=true");
        let read = |word: &str| scene_row(&format!("{shown} preview_word={word}"), 7);
        assert_eq!(read("4294967295")?["preview_word"], u32::MAX);
        assert!(read("unknown").is_err());
        assert!(read("0").is_err());
        Ok(())
    }

    const WORLD: &str =
        "world=1 actor=11 owner=11 view=World slot=2 serial=1 model_generation=1 prop=21";
    const COPY: &str =
        "world=1 actor=12 owner=11 view=Timeline slot=2 serial=2 model_generation=1 prop=22";
    fn fixture() -> String {
        let common = "item=Guid key=Fire";
        let fx = "seq=1 quiet=0 throttled=0 limited=0 peak_mm=0 reason=state salt=Some(0) playing=true views=[true, true] attached=true publication=Ready issued=false";
        format!(
            "0 Campaign sample world=1 frame=1\n\
        1 Belt model frame=1 {WORLD} {common} source=13 model=31\n\
        1 FX pose frame=1 {WORLD} {common} {fx} qpc_100ns=10 id=41 actor_alpha=[Value(0), Absent] prop_alpha=[Value(0), Absent] fx_alpha=[None, None] requested=[0, 1] override=Some([0, 1])\n\
        2 FX scene frame=1 role=A instance=B phase=2 actor=12 owner=11 visible=true attached=true weapons=true view=Timeline\n\
        2 Belt model frame=1 {COPY} {common} source=13 model=32\n\
        2 FX pose frame=1 {COPY} {common} {fx} qpc_100ns=20 id=42 actor_alpha=[Absent, Value(0.25)] prop_alpha=[Value(1), Value(0.25)] fx_alpha=[Absent, Value(0.3)] requested=[1, 0.25] override=Some([1, 0.25])\n\
        3 FX end frame=3 {WORLD} seq=3 quiet=2 throttled=0 limited=0 peak_mm=0\n\
        4 Belt retired world=1 frame=4 actor=11 owner=11 slot=2 serial=1 kind=effect handle=41 submitted=true status=Gone\n"
        )
    }

    #[test]
    fn simultaneous_observations_distinguish_gates_fades_and_effect_readback() {
        let data = validate(&[fixture()]).unwrap();
        assert_eq!(data["direct_samples"], 1);
        assert_eq!(data["camera"][0]["matched_original_zero"]["direct"], 1);
        assert_eq!(data["camera"][1]["matched_partial"]["direct"], 1);
        assert_eq!(data["camera"][1]["original"]["actor_values"], 0);
        let row = &data["pairs"][0]["transitions"][0];
        assert_eq!(row["last_scene"]["visible"], true);
        assert_eq!(row["original"]["camera"][0]["eligible"], true);
        assert_eq!(row["copy"]["camera"][1]["override"], 0.25);
        assert_eq!(row["copy"]["camera"][1]["native_fx"], json!(0.3f32));
        assert_eq!(data["camera"][0]["timeline"]["native_fx_absent"], 1);
        assert_eq!(data["camera"][0]["original"]["native_fx_unknown"], 1);
        assert_eq!(data["placements"][0]["last_effect_gone"], 4);
        assert!(data["placements"][1]["last_effect_gone"].is_null());
        let replaced = validate(&[fixture().replace("status=Gone", "status=Replaced")]).unwrap();
        assert!(replaced["placements"][0]["last_effect_gone"].is_null());
    }
    #[test]
    fn preserve_unreadable_cameras_but_never_certify_them_or_accept_an_exposed_actor() {
        for source in ["actor", "prop"] {
            let input = fixture().replace(
                &format!("{source}_alpha=[Value(0)"),
                &format!("{source}_alpha=[Unknown"),
            );
            let report = validate(std::slice::from_ref(&input)).unwrap();
            let c = &report["camera"][0];
            assert_eq!(c["original"][format!("{source}_unknown")], 1);
            assert_eq!(c["matched_original_zero"]["direct"], 0);
            assert_eq!(c["original"]["playing_hidden"], 0);
            assert_eq!(report["camera"][1]["matched_partial"]["direct"], 1);
            let state = &report["placements"][0]["original_state"][0]["camera"][0];
            assert!(state[source].is_null());
            assert_eq!(state[format!("{source}_absent")], false);
            assert!(segments(vec![input.as_bytes()], Mode::Fade).is_err());
        }
        let exposed = fixture().replace(
            "actor_alpha=[Absent, Value(0.25)]",
            "actor_alpha=[Unknown, Value(0.25)]",
        );
        assert!(validate(&[exposed]).is_err());
    }

    #[test]
    fn second_camera_separates_absence_unknown_and_explicit_zero() {
        let trace = fixture();
        let baseline = validate(std::slice::from_ref(&trace)).unwrap();
        let second = &baseline["camera"][1]["original"];
        assert_eq!(second["actor_absent"], 1);
        assert_eq!(second["prop_absent"], 1);
        assert_eq!(second["native_fx_unknown"], 1);
        for field in [
            "actor_zero",
            "prop_zero",
            "native_fx_zero",
            "override_zero",
            "playing_hidden",
        ] {
            assert_eq!(second[field], 0);
        }
        let suppressed = trace
            .replace(
                "actor_alpha=[Value(0), Absent]",
                "actor_alpha=[Value(0), Unknown]",
            )
            .replace(
                "prop_alpha=[Value(0), Absent]",
                "prop_alpha=[Value(0), Value(0)]",
            )
            .replace("[0, 1]", "[0, 0]");
        let data = validate(std::slice::from_ref(&suppressed)).unwrap();
        let second = &data["camera"][1]["original"];
        assert_eq!(second["actor_unknown"], 1);
        assert_eq!(second["actor_absent"], 0);
        assert_eq!(second["actor_zero"], 0);
        assert_eq!(second["prop_zero"], 1);
        assert_eq!(second["override_zero"], 1);
        assert_eq!(second["native_fx_zero"], 0);
        assert_eq!(second["playing_hidden"], 0);
        assert_eq!(data["camera"][1]["matched_partial"]["direct"], 0);
        assert_eq!(data["camera"][0]["matched_original_zero"]["direct"], 1);
        let measured = suppressed
            .replace(
                "actor_alpha=[Value(0), Unknown]",
                "actor_alpha=[Value(0), Value(0)]",
            )
            .replace("fx_alpha=[None, None]", "fx_alpha=[Unknown, Value(0)]");
        let data = validate(&[measured]).unwrap();
        let second = &data["camera"][1]["original"];
        assert_eq!(second["actor_zero"], 1);
        assert_eq!(second["native_fx_zero"], 1);
        assert_eq!(second["native_fx_unknown"], 0);
        assert_eq!(second["playing_hidden"], 1);
    }

    #[test]
    fn require_a_complete_sequence_and_stop_at_the_last_observation() {
        let shifted = fixture().replace("2 FX pose frame=1", "2 FX pose frame=2");
        let data = validate(std::slice::from_ref(&shifted)).unwrap();
        assert_eq!(data["inferred_samples"], 1);
        assert_eq!(data["camera"][0]["matched_original_zero"]["direct"], 0);
        assert_eq!(data["camera"][0]["matched_original_zero"]["inferred"], 1);
        for gap in [
            shifted.replace("seq=3 quiet=2", "seq=2 quiet=1"),
            shifted.replace("2 FX pose frame=2", "2 FX pose frame=4"),
            shifted.replace("world=1 actor=12", "world=3 actor=12"),
        ] {
            let data = validate(&[gap]).unwrap();
            assert_eq!(data["without_overlap"], 1);
            assert_eq!(data["inferred_samples"], 0);
        }
    }
    #[test]
    fn incomplete_publication_or_missing_model_is_partial_evidence() {
        let trace = fixture();
        let pending = trace
            .replace("playing=true", "playing=false")
            .replace("salt=Some(0)", "salt=None")
            .replace("publication=Ready", "publication=Loading")
            .replace("override=Some([1, 0.25])", "override=None")
            .replace("override=Some([0, 1])", "override=None");
        let data = validate(&[pending]).unwrap();
        assert_eq!(data["frames"]["unresolved_playback"], 2);
        assert_eq!(
            data["pairs"][0]["transitions"][0]["camera"],
            json!(["pending", "pending"])
        );
        let missing = trace
            .lines()
            .filter(|l| !l.starts_with("2 Belt model"))
            .collect::<Vec<_>>()
            .join("\n");
        let data = validate(&[missing]).unwrap();
        assert_eq!(data["pairs_without_source"], 1);
        assert_eq!(data["camera"][1]["matched_partial"]["direct"], 0);
    }

    #[test]
    fn a_phase_requires_an_explicit_fresh_sample_from_the_same_world_generation() {
        let scene = "2 FX scene frame=1 role=A instance=B phase=46 actor=12 owner=11 visible=true attached=true weapons=false view=Timeline world=1 phase_request=1 phase_slots=0010";
        let prior = fixture().lines().take(3).collect::<Vec<_>>().join("\n");
        let next = prior
            .lines()
            .last()
            .unwrap()
            .replace("frame=1", "frame=2")
            .replace("qpc_100ns=10", "qpc_100ns=20")
            .replace("seq=1", "seq=2")
            .replace("reason=state", "reason=phase");
        let trace = format!("{prior}\n{scene}\n{next} phase_request=1\n");
        let report = validate(std::slice::from_ref(&trace)).unwrap();
        let group = &report["phase_snapshots"][0];
        assert_eq!(group["complete"], true);
        assert_eq!(group["samples"][2]["age_frames"], 1);
        assert_eq!(group["samples"][2]["pose"]["camera"][0]["override"], 0.);
        let replacement = scene
            .replace("instance=B", "instance=C")
            .replace("phase_request=1", "phase_request=2");
        let repeated = validate(&[format!(
            "{prior}\n{scene}\n{replacement}\n{next} phase_request=2\n"
        )])
        .unwrap();
        assert_eq!(repeated["phase_snapshots"][0]["complete"], false);
        assert_eq!(repeated["phase_snapshots"][1]["complete"], true);
        assert_eq!(repeated["phase_snapshots"][1]["scene"]["instance"], "C");
        let pending = validate(&[format!("{prior}\n{scene}\n")]).unwrap();
        assert_eq!(pending["phase_snapshots"][0]["complete"], false);
        let exhausted = replacement.replace("phase_request=2", "phase_request=0");
        let descheduled = format!("{prior}\n{scene}\n{exhausted}\n");
        let data = validate(std::slice::from_ref(&descheduled)).unwrap();
        assert_eq!(data["phase_budget_hits"], 1);
        assert_eq!(data["phase_snapshots"][0]["complete"], false);
        assert!(validate(&[format!("{descheduled}{next} phase_request=1\n")]).is_err());
        for change in [
            trace.replace("phase_request=1\n", "phase_request=2\n"),
            trace.replace("phase_slots=0010", "phase_slots=1000"),
            trace.replace("phase_request=1\n", "\n"),
        ] {
            assert!(validate(&[change]).is_err());
        }
    }

    #[test]
    fn pair_only_live_copy_lanes_with_their_own_tickets_and_timestamps() {
        let rows = fixture();
        let prior = rows.lines().take(6).collect::<Vec<_>>().join("\n");
        let event = "3 FX scene frame=2 role=A instance=B phase=42 actor=12 owner=11 visible=true attached=true weapons=true view=Timeline world=1 phase_request=1 phase_slots=0010 copy_request=2 copy_slots=0010";
        let next = |i, request, qpc| {
            format!(
                "{} phase_request={request}",
                rows.lines()
                    .nth(i)
                    .unwrap()
                    .replace("frame=1", "frame=2")
                    .replace("seq=1", "seq=2")
                    .replace("reason=state", "reason=phase")
                    .replace("qpc_100ns=10", &format!("qpc_100ns={qpc}"))
                    .replace("qpc_100ns=20", &format!("qpc_100ns={qpc}"))
            )
        };
        let copy = next(5, 2, 30);
        let original = next(2, 1, 40);
        let trace = format!("{prior}\n{event}\n{copy}\n{original}\n");
        let data = validate(std::slice::from_ref(&trace)).unwrap();
        assert_eq!(data["direct_samples"], 2);
        assert_eq!(data["camera"][0]["matched_original_zero"]["direct"], 2);
        for (i, view, qpc) in [(0, "World", 40), (1, "Timeline", 30)] {
            let group = &data["phase_snapshots"][i];
            assert_eq!(group["view"], view);
            assert_eq!(group["world_request"], 1);
            assert_eq!(group["complete"], true);
            assert_eq!(group["samples"][2]["pose"]["qpc_100ns"], qpc);
        }
        for bad in [
            trace.replace("phase_request=2\n", "phase_request=1\n"),
            trace.replace("copy_slots=0010", "copy_slots=0100"),
            trace.replace("weapons=true", "weapons=false"),
            trace.replace("copy_request=2", "copy_request=1"),
        ] {
            assert!(validate(&[bad]).is_err());
        }
    }
    #[test]
    fn a_direct_role_can_return_the_same_placement_without_reviving_a_phase_request() {
        let prior = fixture().lines().take(3).collect::<Vec<_>>().join("\n");
        let pose = prior.lines().last().unwrap();
        let scene = "2 FX scene frame=1 role=A instance=B phase=46 actor=12 owner=11 visible=true attached=true weapons=false view=Timeline world=1 phase_request=1 phase_slots=0010";
        let direct = pose
            .replace("view=World", "view=Direct")
            .replace("frame=1", "frame=2");
        let resumed = pose.replace("frame=1", "frame=3");
        let start = format!(
            "{prior}\n{scene}\n2 FX end frame=1 {WORLD} seq=1 quiet=0 throttled=0 limited=0 peak_mm=0\n"
        );
        let input = format!(
            "{start}{direct}\n3 FX end frame=2 {} seq=1 quiet=0 throttled=0 limited=0 peak_mm=0\n{resumed}",
            WORLD.replace("view=World", "view=Direct")
        );
        let report = validate(std::slice::from_ref(&input)).unwrap();
        assert_eq!(report["placements"][0]["resumes"], 1);
        assert_eq!(report["placements"][0]["original_state"][0]["through"], 1);
        assert_eq!(report["phase_snapshots"][0]["complete"], false);
        for bad in [
            format!("{input} phase_request=1\n"),
            format!("{start}{direct} phase_request=1\n"),
            format!(
                "{start}3 Belt retired world=1 frame=2 actor=11 owner=11 slot=2 serial=1 kind=effect handle=41 submitted=true status=Gone\n{resumed}\n"
            ),
        ] {
            assert!(validate(&[bad]).is_err());
        }
    }
    #[test]
    fn a_prepared_model_can_be_retired_before_the_actor_is_shown() {
        let mut input = fixture()
            .lines()
            .filter(|line| !line.starts_with("2 FX pose"))
            .collect::<Vec<_>>()
            .join("\n");
        input.push_str("\n2 FX scene frame=2 role=A instance=B phase=3 actor=12 owner=11 visible=false attached=true weapons=false view=Timeline\n\
         2 Belt state frame=2 world=1 actor=12 owner=11 view=Timeline selected=0000 resource=0000 placed=0000 requested_fx=0000 playing=0000\n\
         3 Belt retired world=1 frame=3 actor=12 owner=11 slot=2 serial=2 kind=prop handle=22 submitted=true status=Gone\n");
        input.push_str("4 FX scene frame=4 role=C instance=B phase=3 actor=13 owner=0 visible=true attached=true weapons=true view=Timeline\n");
        let report = validate(&[input]).unwrap();
        assert_eq!(report["timeline_events"][3]["owner"], "0");
        assert_eq!(report["copy_placements"], 0);
        assert_eq!(report["prepared_without_pose"][0]["prop_gone"], 3);
        assert_eq!(report["timeline_events"][1]["scene"]["weapons"], false);
        assert_eq!(report["timeline_events"][2]["belt"]["playing"], "0000");
    }
    #[test]
    fn compare_all_slots_and_keep_positions_separate_from_entity_identity() {
        let input = fixture()
            .replace(COPY, &COPY.replace("slot=2", "slot=1"))
            .replace(
                "id=41",
                "id=41 emitter=Some([0, 0, 0]) actual=Some([0, 0, 0])",
            )
            .replace(
                "id=42",
                "id=42 emitter=Some([1, 2, 3]) actual=Some([1, 2, 3])",
            );
        let data = validate(std::slice::from_ref(&input)).unwrap();
        assert_eq!(data["direct_samples"], 0);
        assert_eq!(data["resources"]["effects"], 2);
        assert_eq!(data["resources"]["matches_emitter"], 2);
        assert_eq!(data["resources"]["largest_separated_group"], 2);
        let same = input.replace("actual=Some([1, 2, 3])", "actual=Some([0, 0, 0])");
        let data = validate(&[same]).unwrap();
        assert_eq!(data["resources"]["coincident_frames"], 1);
        assert_eq!(data["resources"]["matches_emitter"], 1);
        for (old, new) in [
            ("model=32", "model=31"),
            ("serial=2", "serial=1"),
            ("id=42", "id=41"),
            ("prop=22", "prop=21"),
            ("prop=22", "prop=41"),
            ("actual=Some([1, 2, 3])", "actual=Some([NaN, 0, 0])"),
        ] {
            assert!(validate(&[input.replace(old, new)]).is_err(), "{old}");
        }
        let later = input
            .replace("2 FX pose frame=1", "2 FX pose frame=5")
            .replace("id=42", "id=41");
        assert!(validate(&[later]).is_ok());
        let displaced = input
            .replace("2 FX pose frame=1", "2 FX pose frame=2")
            .replace("id=42", "id=41");
        assert!(validate(&[displaced]).is_err());
    }
    #[test]
    fn renderer_object_aliases_are_checked_only_on_direct_rows_in_the_same_frame() {
        let trace = fixture()
            .replace(
                "id=41",
                "id=41 actual=Some([0, 0, 1]) prop_visual=01 fx_visual=02",
            )
            .replace(
                "id=42",
                "id=42 actual=Some([0, 0, 2]) prop_visual=03 fx_visual=04",
            );
        let read = validate(std::slice::from_ref(&trace)).unwrap();
        assert_eq!(read["resources"]["visual_pairs"], 2);
        assert_eq!(read["resources"]["largest_visual_group"], 2);
        assert_eq!(read["resources"]["concurrent_visual_frames"], 1);
        assert_eq!(read["pairs"][0]["transitions"][0]["copy"]["fx_visual"], "4");
        for id in ["00", "01", "02", "03"] {
            assert!(
                validate(&[trace.replace("fx_visual=04", &format!("fx_visual={id}"))]).is_err()
            );
        }
        let later = trace
            .replace("fx_visual=04", "fx_visual=02")
            .replace("2 FX pose frame=1", "2 FX pose frame=2");
        let report = validate(&[later]).unwrap();
        assert_eq!(report["resources"]["largest_visual_group"], 1);
        assert_eq!(report["inferred_samples"], 1);
        let absent = trace.replace("prop_visual=03", "prop_visual=0");
        assert_eq!(validate(&[absent]).unwrap()["resources"]["visual_pairs"], 1);
        assert_eq!(
            validate(&[fixture()]).unwrap()["resources"]["visual_pairs"],
            0
        );
    }
    #[test]
    fn reject_crossed_sources_stale_handles_and_invalid_overrides() {
        for (old, new) in [
            ("source=13 model=32", "source=14 model=32"),
            ("model=32", "model=31"),
            ("prop=22", "prop=21"),
            ("id=42", "id=41"),
            ("frame=4 actor=11", "frame=2 actor=11"),
            ("id=42", "id=21"),
            ("override=Some([1, 0.25])", "override=Some([0, 0.25])"),
        ] {
            assert!(validate(&[fixture().replace(old, new)]).is_err(), "{old}");
        }
    }
}
