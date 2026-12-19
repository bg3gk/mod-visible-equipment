//! Check both cameras in a client log recorded with the fx-trace feature.
use std::{
    collections::BTreeMap,
    env,
    fs::File,
    io::{BufRead, BufReader, Read},
};
#[path = "fades/photo.rs"]
mod photo;
#[path = "fades/scrolls.rs"]
mod scrolls;
#[path = "fades/timeline.rs"]
mod timeline;
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn field<'a>(line: &'a str, key: &str) -> Result<&'a str> {
    line.split_ascii_whitespace()
        .find_map(|word| word.strip_prefix(key))
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("Missing {key}").into())
}
fn pair<'a>(line: &'a str, key: &str) -> Result<[&'a str; 2]> {
    let raw = line
        .split_once(key)
        .and_then(|(_, rest)| rest.split_once(']'))
        .ok_or("Missing camera pair")?
        .0;
    let (left, right) = raw.split_once(',').ok_or("Missing camera")?;
    Ok([left.trim(), right.trim()])
}
fn position(line: &str, key: &str) -> Result<Option<[f32; 3]>> {
    let Some((_, tail)) = line.split_once(key) else {
        return Ok(None);
    };
    if tail.split_ascii_whitespace().next() == Some("None") {
        return Ok(None);
    }
    let raw = tail
        .strip_prefix("Some([")
        .and_then(|v| v.split_once("])"))
        .ok_or("Missing position")?
        .0;
    coordinates(raw).map(Some)
}
fn coordinates(raw: &str) -> Result<[f32; 3]> {
    let mut coords = raw.split(',');
    let mut result = [0.; 3];
    for axis in &mut result {
        *axis = coords
            .next()
            .ok_or("Missing coordinate")?
            .trim()
            .parse::<f32>()?;
        if !axis.is_finite() {
            return Err("Invalid coordinate".into());
        }
    }
    if coords.next().is_some() {
        return Err("Too many coordinates".into());
    }
    Ok(result)
}
fn alpha(value: &str) -> Result<f32> {
    let x = value.parse::<f32>()?;
    if !(0.0..=1.0).contains(&x) {
        return Err("Invalid camera alpha".into());
    }
    Ok(x)
}
#[derive(Clone, Copy, PartialEq)]
enum Readback {
    Unknown,
    Absent,
    Value(f32),
}
impl Readback {
    fn read(value: &str, mode: Mode) -> Result<Self> {
        match value {
            "Unknown" if mode == Mode::Timeline => Ok(Self::Unknown),
            "Absent" => Ok(Self::Absent),
            _ => Ok(Self::Value(alpha(
                value
                    .strip_prefix("Value(")
                    .and_then(|v| v.strip_suffix(')'))
                    .ok_or("Unknown opacity")?,
            )?)),
        }
    }
    fn effective(self) -> Option<f32> {
        match self {
            Self::Value(v) => Some(v),
            Self::Absent => Some(1.),
            Self::Unknown => None,
        }
    }
    fn measured(self) -> Option<f32> {
        if let Self::Value(v) = self {
            Some(v)
        } else {
            None
        }
    }
}
fn handle(line: &str, key: &str) -> Result<u64> {
    let n = u64::from_str_radix(field(line, key)?, 16)?;
    if [0, 0xffc0_0000_0000_0000, u64::MAX].contains(&n) {
        return Err(format!("Invalid {key}").into());
    }
    Ok(n)
}

#[derive(Clone, PartialOrd, Ord, PartialEq, Eq)]
struct Target {
    world: u64,
    actor: u64,
    owner: u64,
    view: String,
    slot: u8,
    serial: u64,
    model: u64,
    prop: u64,
}
impl Target {
    fn read(line: &str) -> Result<Self> {
        let target = Self {
            world: field(line, "world=")?.parse()?,
            actor: handle(line, "actor=")?,
            owner: handle(line, "owner=")?,
            view: field(line, "view=")?.to_owned(),
            slot: field(line, "slot=")?.parse()?,
            serial: field(line, "serial=")?.parse()?,
            model: field(line, "model_generation=")?.parse()?,
            prop: handle(line, "prop=")?,
        };
        if target.world == 0
            || target.slot >= 4
            || target.model == 0
            || target.serial == 0
            || target.actor == target.prop
            || target.owner == target.prop
        {
            return Err("Invalid placement identity".into());
        }
        Ok(target)
    }

    fn resource(&self, object: Object) -> Resource {
        Resource {
            world: self.world,
            actor: self.actor,
            owner: self.owner,
            slot: self.slot,
            serial: self.serial,
            object,
        }
    }

    fn resources(&self, effect: u64) -> [Resource; 2] {
        [
            self.resource(Object::Prop(self.prop)),
            self.resource(Object::Effect(effect)),
        ]
    }
}

#[derive(Clone, Copy, PartialOrd, Ord, PartialEq, Eq)]
enum Object {
    Prop(u64),
    Effect(u64),
}

// A prop and its emitter are retired independently. They can outlive a
// particular view or model generation of the same registration.
#[derive(Clone, Copy, PartialOrd, Ord, PartialEq, Eq)]
struct Resource {
    world: u64,
    actor: u64,
    owner: u64,
    slot: u8,
    serial: u64,
    object: Object,
}
impl Resource {
    fn retired(line: &str) -> Result<Self> {
        let id = handle(line, "handle=")?;
        let resource = Self {
            world: field(line, "world=")?.parse()?,
            actor: handle(line, "actor=")?,
            owner: handle(line, "owner=")?,
            slot: field(line, "slot=")?.parse()?,
            serial: field(line, "serial=")?.parse()?,
            object: match field(line, "kind=")? {
                "prop" => Object::Prop(id),
                "effect" => Object::Effect(id),
                _ => return Err("Unknown retired object".into()),
            },
        };
        if resource.world == 0
            || resource.serial == 0
            || resource.slot >= 4
            || !matches!(field(line, "status=")?, "Gone" | "Replaced")
        {
            return Err("Invalid retirement".into());
        }
        Ok(resource)
    }
}

enum Lifetime {
    Observed(u64),
    Retired,
}

#[derive(Default)]
struct Lifetimes {
    world: u64,
    left: u64,
    resources: BTreeMap<Resource, Lifetime>,
}
impl Lifetimes {
    fn observe(&mut self, line: &str) -> Result<()> {
        if line.contains(" Belt retired ") {
            let frame = field(line, "frame=")?.parse::<u64>()?;
            match self
                .resources
                .insert(Resource::retired(line)?, Lifetime::Retired)
            {
                Some(Lifetime::Retired) => return Err("Duplicate retirement".into()),
                Some(Lifetime::Observed(last)) if last > frame => {
                    return Err("Retirement before the last observation".into());
                }
                _ => {}
            }
        } else if line.contains(" Campaign leave ") {
            // The Host generation on leave and the client's world counter
            // are independent. Close only the client worlds already seen.
            self.left = self.world;
        } else if line.contains(" Campaign sample ")
            || line.contains(" world=")
                && [
                    " Belt model ",
                    " Belt state ",
                    " Belt lifetime ",
                    " FX scene ",
                ]
                .iter()
                .any(|key| line.contains(key))
        {
            self.world = self.world.max(field(line, "world=")?.parse()?);
        }
        Ok(())
    }

    fn active(&self, t: &Target, id: u64) -> bool {
        t.world >= self.world
            && t.world > self.left
            && t.resources(id)
                .iter()
                .all(|r| !matches!(self.resources.get(r), Some(Lifetime::Retired)))
    }

    fn pose(&mut self, t: &Target, id: u64, frame: u64, row: usize) -> Result<()> {
        if !self.active(t, id) {
            return Err(format!("Pose after retirement or world change at line {row}").into());
        }
        self.world = t.world;
        for resource in t.resources(id) {
            if let Some(Lifetime::Observed(last)) =
                self.resources.insert(resource, Lifetime::Observed(frame))
                && last > frame
            {
                return Err(format!("Out-of-order resource observation at line {row}").into());
            }
        }
        Ok(())
    }
}
#[derive(Debug, Default)]
struct Counts {
    poses: usize,
    motion: usize,
    ended: usize,
    quiet: u128,
    throttled: u128,
    limited: u128,
    peak_mm: f32,
    fading: usize,
    hidden: usize,
    published_next_pose: usize,
    unpublished: usize,
    effect_changes: usize,
    published: usize,
    max_publish_frames: u64,
    max_publish_us: Option<u64>,
    issued_without_readback: usize,
    unresolved_playback: usize,
    unconfirmed_fade: usize,
    unconfirmed_hidden: usize,
    ready_without_playback: usize,
    unknown_publications: usize,
}

#[derive(Default)]
struct History {
    frame: u64,
    seq: u64,
    id: u64,
    salt: Option<u8>,
    requested: Option<(u64, Option<u64>)>,
    playing: bool,
    publication: Option<Publication>,
    pending: [Option<(f32, usize)>; 2],
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Timeline,
    Fade,
    Steady,
    Photo,
    Publication,
}

#[derive(Clone, Copy, PartialEq, PartialOrd)]
enum Publication {
    Issued,
    Absent,
    Loading,
    Ready,
}

impl Publication {
    fn read(line: &str, row: usize, mode: Mode, issued: bool) -> Result<Option<Self>> {
        match field(line, "publication=") {
            Ok("Unknown") if issued && field(line, "actual=")? == "None" => Ok(Some(Self::Issued)),
            Ok("Absent") => Ok(Some(Self::Absent)),
            Ok("Loading") => Ok(Some(Self::Loading)),
            Ok("Ready") => Ok(Some(Self::Ready)),
            Err(_)
                if matches!(mode, Mode::Steady | Mode::Photo | Mode::Fade)
                    && !line.contains("publication=") =>
            {
                Ok(None)
            }
            _ => Err(format!("Unverified effect publication at line {row}").into()),
        }
    }
}

// The play command can return a reserved handle before it has readable
// storage. Its acknowledgement proves issuance, never absence or playback.
fn command(line: &str) -> Option<String> {
    let (stamp, body) = line.split_once(" Halo ")?;
    stamp.parse::<u64>().ok()?;
    let key = body.split_ascii_whitespace().next()?;
    if field(body, "started=").ok()? != "1"
        || field(body, "attempt=").ok()?.parse::<u8>().ok()? == 0
    {
        return None;
    }
    Some(key.to_owned())
}

#[cfg(test)]
fn check(reader: impl BufRead, mode: Mode) -> Result<Counts> {
    segments(vec![reader], mode)
}

fn segments(mut readers: Vec<impl BufRead>, mode: Mode) -> Result<Counts> {
    let numbered = readers.len() > 1;
    let mut run = None;
    for (index, reader) in readers.iter_mut().enumerate() {
        let head = reader.fill_buf()?;
        let first = head.split(|&b| b == b'\n').next().unwrap_or_default();
        let header = std::str::from_utf8(first)?;
        if numbered || header.contains(" Journal run=") {
            let (_, body) = header
                .split_once(" Journal ")
                .ok_or("Expected segment header")?;
            let id = field(body, "run=")?;
            let number = field(body, "segment=")?.parse::<usize>()?;
            if number != index + 1 || run.get_or_insert_with(|| id.to_owned()) != id {
                return Err(
                    "Expected consecutive journal segments from one run, starting at 1".into(),
                );
            }
        }
    }
    let mut cycle = photo::Cycle::default();
    let mut lifetimes = Lifetimes::default();
    let mut history = BTreeMap::<Target, History>::new();
    let mut counts = Counts::default();
    let mut last_command = None;
    let mut last_qpc = None;
    let lines = readers
        .into_iter()
        .flat_map(|reader| reader.lines().enumerate());
    for (index, (offset, line)) in lines.enumerate() {
        let line = line?;
        if line.contains(" Journal run=") {
            if offset != 0 {
                return Err("Pass each journal segment as a separate file".into());
            }
            continue;
        }
        if line.contains(" Journal dropped ") || line.contains(" Journal oversized ") {
            return Err(format!("Incomplete trace at line {}", index + 1).into());
        }
        let issued_key = std::mem::replace(&mut last_command, command(&line));
        lifetimes.observe(&line)?;
        if mode == Mode::Photo {
            cycle.observe(&line, &history, &lifetimes)?;
        }
        let pose = line.contains(" FX pose ");
        let end = line.contains(" FX end ");
        if !pose && !end && !line.contains(" FX count ") {
            continue;
        }
        let row = index + 1;
        let frame = field(&line, "frame=")?.parse::<u64>()?;
        let target = Target::read(&line)?;
        let effect = pose.then(|| handle(&line, "id=")).transpose()?;
        if let Some(id) = effect {
            lifetimes.pose(&target, id, frame, row)?;
        }
        let state = history.entry(target).or_default();
        let seq = field(&line, "seq=")?.parse::<u64>()?;
        let quiet = field(&line, "quiet=")?.parse::<u64>()?;
        let throttled = field(&line, "throttled=")?.parse::<u64>()?;
        let limited = field(&line, "limited=")?.parse::<u64>()?;
        let peak = field(&line, "peak_mm=")?.parse::<f32>()?;
        let skip = u128::from(quiet) + u128::from(throttled) + u128::from(limited);
        if u128::from(seq) != u128::from(state.seq) + skip + u128::from(pose)
            || frame < state.frame
            || !peak.is_finite()
            || peak < 0.
            || state.seq == 0 && (!pose || skip != 0)
            || (!pose || skip != 0) && state.pending.iter().any(Option::is_some)
        {
            return Err(format!("Missing or out-of-order observation at line {row}").into());
        }
        counts.quiet += u128::from(quiet);
        counts.throttled += u128::from(throttled);
        counts.limited += u128::from(limited);
        counts.peak_mm = counts.peak_mm.max(peak);
        if end {
            counts.unresolved_playback += usize::from(state.requested.is_some());
            *state = History::default();
            counts.ended += 1;
            continue;
        }
        if pose {
            match field(&line, "reason=")? {
                "state" => {}
                "phase"
                    if state.seq != 0 && field(&line, "phase_request=")?.parse::<usize>()? != 0 => {
                }
                "motion" if state.seq != 0 => counts.motion += 1,
                _ => return Err(format!("Unknown pose reason at line {row}").into()),
            }
        }
        state.frame = frame;
        state.seq = seq;
        let Some(id) = effect else {
            continue;
        };
        let playing = field(&line, "playing=")?.parse::<bool>()?;
        let salt = match field(&line, "salt=")? {
            "None" if !playing => None,
            field => Some(
                field
                    .strip_prefix("Some(")
                    .and_then(|v| v.strip_suffix(')'))
                    .and_then(|v| v.parse::<u8>().ok())
                    .filter(|s| *s < 128)
                    .ok_or("Missing or invalid effect generation")?,
            ),
        };
        let attached = field(&line, "attached=")?.parse::<bool>()?;
        let views = pair(&line, "views=[")?;
        let source = pair(&line, "actor_alpha=[")?;
        let model = pair(&line, "prop_alpha=[")?;
        let before = line
            .contains(" before=")
            .then(|| pair(&line, "before=["))
            .transpose()?;
        let request = pair(&line, "requested=[")?;
        let override_pair = if field(&line, "override=")? == "None" {
            None
        } else {
            Some(pair(&line, "override=Some([")?)
        };
        if !attached || views == ["false"; 2] {
            return Err(format!("Stale placement at line {row}").into());
        }
        let qpc = if line.contains(" qpc_100ns=") {
            let stamp = field(&line, "qpc_100ns=")?.parse::<u64>()?;
            if stamp == 0 || last_qpc.is_some_and(|q| q > stamp) {
                return Err(format!("Invalid pose timestamp at line {row}").into());
            }
            Some(stamp)
        } else {
            None
        };
        if counts.poses != 0 && qpc.is_some() != last_qpc.is_some() {
            return Err(format!("Incomplete pose timestamps at line {row}").into());
        }
        last_qpc = qpc;
        let issued = if qpc.is_some() || line.contains(" issued=") {
            field(&line, "issued=")?.parse::<bool>()?
        } else {
            issued_key.is_some_and(|key| field(&line, "key=").is_ok_and(|name| name == key))
        };
        if issued && (seq != 1 || playing || salt.is_some()) {
            return Err(format!("Inconsistent effect request at line {row}").into());
        }
        let publication = Publication::read(&line, row, mode, issued)?;
        let replaced = state.id != id || state.salt.zip(salt).is_some_and(|(a, b)| a != b);
        counts.effect_changes += usize::from(state.id != 0 && replaced);
        if replaced {
            counts.unresolved_playback += usize::from(state.requested.take().is_some());
        }
        if let Some(stage) = publication {
            let invalid = match stage {
                Publication::Issued | Publication::Absent => {
                    salt.is_some() || override_pair.is_some()
                }
                Publication::Loading => salt.is_some(),
                Publication::Ready => salt.is_none() || override_pair.is_none(),
            };
            if invalid || (playing && stage != Publication::Ready) {
                return Err(format!("Inconsistent effect publication at line {row}").into());
            }
            if mode == Mode::Publication
                && !replaced
                && ((state.playing && !playing)
                    || state.publication.is_some_and(|prev| prev > stage))
            {
                return Err(format!("Effect lost publication at line {row}").into());
            }
            counts.ready_without_playback += usize::from(stage == Publication::Ready && !playing);
            counts.issued_without_readback += usize::from(stage == Publication::Issued);
        }
        state.publication = publication;
        if playing {
            if let Some((first, stamp)) = state.requested.take() {
                counts.published += 1;
                counts.max_publish_frames = counts.max_publish_frames.max(frame - first);
                if let Some((since, now)) = stamp.zip(qpc) {
                    counts.max_publish_us = counts.max_publish_us.max(Some((now - since) / 10));
                }
            }
        } else {
            state.requested.get_or_insert((frame, qpc));
        }
        state.playing = playing;
        state.salt = salt;
        state.id = id;
        let mut hidden = false;
        let mut fading = false;
        let mut published = false;
        for camera in 0..2 {
            let expected = alpha(request[camera])?;
            let actual = Readback::read(model[camera], mode)?;
            let actor = Readback::read(source[camera], mode)?;
            let visible = views[camera].parse::<bool>()?;
            if expected > actor.effective().unwrap_or(0.) || (!visible && expected != 0.) {
                return Err(format!(
                    "Request exceeds actor opacity at line {row}, camera {camera}"
                )
                .into());
            }
            if let Some((goal, previous)) = state.pending[camera].take() {
                // Publication of the last write must be observed before this
                // update can replace it with a different opacity.
                let published_value = before.unwrap_or(model)[camera];
                match Readback::read(published_value, mode)? {
                    Readback::Value(v) if v == goal => published = true,
                    Readback::Unknown => counts.unknown_publications += 1,
                    _ => {
                        return Err(format!(
                            "Camera {camera} did not publish line {previous} by line {row}"
                        )
                        .into());
                    }
                }
            }
            if actual.effective().is_some_and(|v| v != expected) {
                if actual != Readback::Absent {
                    return Err(
                        format!("Incorrect model alpha at line {row}, camera {camera}").into(),
                    );
                }
                state.pending[camera] = Some((expected, row));
            }
            hidden |= expected == 0.;
            fading |= expected < 1.;
            if let Some(pair) = override_pair
                && alpha(pair[camera])? != expected
            {
                return Err(format!("Incorrect override at line {row}, camera {camera}").into());
            }
        }
        if (playing && override_pair.is_none())
            || (!playing && fading && !matches!(mode, Mode::Publication | Mode::Timeline))
        {
            return Err(format!("Unconfirmed effect during playback or fade at line {row}").into());
        }
        counts.poses += 1;
        counts.published_next_pose += usize::from(published);
        counts.unpublished += usize::from(!playing);
        counts.fading += usize::from(fading && playing);
        counts.hidden += usize::from(hidden && playing);
        counts.unconfirmed_fade += usize::from(fading && !playing);
        counts.unconfirmed_hidden += usize::from(hidden && !playing);
    }
    let unresolved = history
        .values()
        .filter(|v| v.pending.iter().any(Option::is_some))
        .count();
    if counts.poses == 0 || (counts.poses == counts.unpublished && mode != Mode::Timeline) {
        return Err("No confirmed effect".into());
    }
    counts.unresolved_playback += history.values().filter(|v| v.requested.is_some()).count();
    if mode == Mode::Photo {
        cycle.verify(&counts)?;
    }
    if mode == Mode::Publication && (counts.published == 0 || counts.unresolved_playback != 0) {
        return Err(format!("Expected completed effect publication intervals, observed {} complete and {} unresolved",counts.published,counts.unresolved_playback).into());
    }
    if mode == Mode::Fade && counts.hidden == 0 {
        return Err("No hidden frame".into());
    }
    if unresolved != 0 {
        return Err(format!("{unresolved} unresolved poses").into());
    }
    Ok(counts)
}

fn read(path: std::ffi::OsString) -> Result<String> {
    let mut buf = String::new();
    File::open(path)?
        .take((1 << 20) + 1)
        .read_to_string(&mut buf)?;
    if buf.len() > 1 << 20 {
        return Err("Oversized journal segment or report".into());
    }
    Ok(buf)
}

fn main() -> Result<()> {
    let mut args = env::args_os().skip(1);
    let first = args.next().ok_or(
        "Expected [--steady | --photo | --publication | --timeline | --scrolls <story.json>] <client.log>...",
    )?;
    if first == "--scrolls" {
        return scrolls::run(args);
    }
    if first == "--timeline" {
        return timeline::run(args);
    }
    let mode = match first.to_str() {
        Some("--steady") => Mode::Steady,
        Some("--photo") => Mode::Photo,
        Some("--publication") => Mode::Publication,
        _ => Mode::Fade,
    };
    let path = if mode != Mode::Fade {
        args.next().ok_or("Expected path to client.log")?
    } else {
        first
    };
    let readers = std::iter::once(path)
        .chain(args)
        .map(|path| File::open(path).map(BufReader::new))
        .collect::<std::io::Result<Vec<_>>>()?;
    println!("{:?}", segments(readers, mode)?);
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;

    const FIRST: &str = "0 FX pose frame=4 seq=1 quiet=0 throttled=0 limited=0 peak_mm=0 reason=state owner=11 actor=12 world=3 view=Timeline slot=1 serial=2 model_generation=5 prop=abcd id=45 salt=Some(42) playing=true views=[true, true] attached=true actor_alpha=[Value(0), Absent] prop_alpha=[Absent, Absent] requested=[0, 1] override=Some([0, 1])\n";
    fn next() -> String {
        FIRST
            .replace("frame=4", "frame=5")
            .replace("seq=1", "seq=2")
            .replace("prop_alpha=[Absent", "prop_alpha=[Value(0)")
    }
    #[test]
    fn rotation_preserves_the_preceding_pose_and_rejects_ambiguous_history() {
        let first = format!("0 Journal run=1-123 segment=1\n{FIRST}");
        let second = format!("1 Journal run=1-123 segment=2\n{}", next());
        let audit = |a: &str, b: &str| segments(vec![a.as_bytes(), b.as_bytes()], Mode::Fade);
        assert_eq!(audit(&first, &second).unwrap().published_next_pose, 1);
        assert!(check(second.as_bytes(), Mode::Fade).is_err());
        assert!(check(format!("{first}{second}").as_bytes(), Mode::Fade).is_err());
        assert!(audit(&second, &first).is_err());
        assert!(audit(&first, &next()).is_err());
        for broken in [
            second.replace("1-123", "1-222"),
            second.replace("segment=2", "segment=3"),
            format!("{second}2 Journal dropped records=1\n"),
            format!("{second}2 Journal oversized bytes=1048578\n"),
        ] {
            assert!(audit(&first, &broken).is_err());
        }
    }

    #[test]
    fn both_camera_overrides_and_follow_up_are_required() {
        let good = format!("{FIRST}{}", next());
        assert_eq!(
            check(good.as_bytes(), Mode::Fade)
                .unwrap()
                .published_next_pose,
            1
        );
        for invalid in [
            FIRST.to_owned(),
            good.replace("Some([0, 1])", "None"),
            good.replace("id=45", "id=0"),
            good.replace("salt=Some(42)", "salt=None"),
            good.replace("prop_alpha=[Value(0)", "prop_alpha=[Value(1)"),
            good.replace("[0, 1]", "[NaN, 1]"),
            good.replace("[0, 1]", "[0, 1.1]"),
            good.replace("Some([0, 1])", "Some([1, 0])"),
            good.replace("playing=true", "playing=false"),
            good.replace("attached=true", "attached=false"),
            good.replace("views=[true, true]", "views=[true, false]"),
            good.replace(
                "actor_alpha=[Value(0), Absent]",
                "actor_alpha=[Absent, Value(0.5)]",
            ),
            good.replace("Value(0)", "Unknown"),
        ] {
            assert!(check(invalid.as_bytes(), Mode::Fade).is_err(), "{invalid}");
        }
    }

    #[test]
    fn changing_opacity_requires_an_independent_readback_of_the_earlier_request() {
        let ramp = next()
            .replace("Value(0)", "Value(0.25)")
            .replace("[0, 1]", "[0.25, 1]");
        let trace = format!("{FIRST}{ramp}");
        assert!(check(trace.as_bytes(), Mode::Fade).is_err());
        for (previous, valid) in [
            ("Value(0)", true),
            ("Absent", false),
            ("Unknown", false),
            ("Value(0.25)", false),
        ] {
            let step = ramp.replace('\n', &format!(" before=[{previous}, Absent]\n"));
            let log = format!("{FIRST}{step}");
            assert_eq!(check(log.as_bytes(), Mode::Fade).is_ok(), valid, "{log}");
            if previous == "Unknown" {
                let ready = log.replace(" playing=", " publication=Ready playing=");
                let partial = check(ready.as_bytes(), Mode::Timeline).unwrap();
                assert_eq!(partial.unknown_publications, 1);
                assert_eq!(partial.published_next_pose, 0);
            }
        }
    }

    #[test]
    fn publication_cannot_cross_retirement_or_a_world_boundary() {
        let issued = FIRST
            .replace("Some(42)", "None")
            .replace("playing=true", "playing=false publication=Loading")
            .replace("override=Some([0, 1])", "override=None");
        let played = next().replace("playing=true", "playing=true publication=Ready");
        let audit = |event: &str| {
            let trace = format!("{issued}{event}\n{played}");
            check(trace.as_bytes(), Mode::Publication)
        };
        let removed = "1 Belt retired world=3 frame=5 actor=12 owner=11 slot=1 serial=2 kind=effect handle=45 submitted=true status=Gone";
        for event in [
            removed.to_owned(),
            removed.replace("Gone", "Replaced"),
            removed.replace("kind=effect handle=45", "kind=prop handle=abcd"),
            "1 Campaign sample world=4 frame=1".into(),
            "1 Belt model world=4 frame=1".into(),
            "1 Belt state world=4 frame=1".into(),
            "1 Belt lifetime world=4 frame=1".into(),
            "1 FX scene world=4 frame=1".into(),
            "1 Campaign leave generation=1".into(),
        ] {
            assert!(audit(&event).is_err(), "stale playback after {event}");
        }
        for event in [
            removed.replace("world=3", "world=2"),
            removed.replace("actor=12", "actor=22"),
            removed.replace("owner=11", "owner=22"),
            removed.replace("slot=1", "slot=0"),
            removed.replace("serial=2", "serial=3"),
            removed.replace("handle=45", "handle=ab"),
            removed.replace("kind=effect", "kind=prop"),
            "1 Campaign sample world=3 frame=5".into(),
        ] {
            assert_eq!(audit(&event).unwrap().published, 1);
        }
        let before = format!("{issued}{played}{}", removed.replace("frame=5", "frame=4"));
        assert!(check(before.as_bytes(), Mode::Publication).is_err());
        let after = format!("{issued}{played}{removed}");
        assert_eq!(
            check(after.as_bytes(), Mode::Publication)
                .unwrap()
                .published,
            1
        );
    }

    #[test]
    fn a_new_world_can_reuse_identifiers_but_cannot_reopen_a_preceding_world() {
        let old = FIRST
            .replace("prop_alpha=[Absent", "prop_alpha=[Value(0)")
            .replace("playing=true", "playing=true publication=Ready");
        let new = old.replace("world=3", "world=4");
        let trace = format!("{old}1 Campaign leave generation=1\n{new}");
        assert_eq!(check(trace.as_bytes(), Mode::Fade).unwrap().poses, 2);
        let stale = format!("{trace}{}", next());
        assert!(check(stale.as_bytes(), Mode::Fade).is_err());
    }

    #[test]
    fn startup_audit_separates_unconfirmed_fade_from_verified_playback() {
        let start = FIRST
            .replace("playing=true", "playing=false")
            .replace("Some(42)", "None")
            .replace("Some([0, 1])", "None publication=Absent");
        let loading = next()
            .replace("playing=true", "playing=false")
            .replace("Value(0)", "Value(0.3)")
            .replace("[0, 1]", "[0.3, 1]")
            .replace("Some(42)", "None")
            .replace(
                "Some([0.3, 1])",
                "None publication=Loading before=[Value(0), Absent]",
            );
        let ready = next()
            .replace("seq=2", "seq=3")
            .replace("frame=5", "frame=6")
            .replace("Value(0)", "Value(0.5)")
            .replace("[0, 1]", "[0.5, 1]")
            .replace("playing=true", "playing=false publication=Ready");
        let played = ready
            .replace("seq=3", "seq=4")
            .replace("frame=6", "frame=7")
            .replace("playing=false", "playing=true");
        let trace = format!("{start}{loading}{ready}{played}");
        let result = check(trace.as_bytes(), Mode::Publication).unwrap();
        assert_eq!((result.unconfirmed_fade, result.unconfirmed_hidden), (3, 1));
        assert_eq!((result.fading, result.hidden), (1, 0));
        assert_eq!(
            (result.max_publish_frames, result.ready_without_playback),
            (3, 1)
        );
        assert_eq!(
            (result.published_next_pose, result.unresolved_playback),
            (1, 0)
        );
        for mode in [Mode::Fade, Mode::Steady, Mode::Photo] {
            assert!(check(trace.as_bytes(), mode).is_err());
        }
        let dropped = ready
            .replace("seq=3", "seq=5")
            .replace("frame=6", "frame=8");
        let resumed = played
            .replace("seq=4", "seq=6")
            .replace("frame=7", "frame=9");
        for broken in [
            trace.replace("publication=Loading", ""),
            trace.replace("publication=Loading", "publication=Unknown"),
            trace.replace("publication=Loading", "publication=Replaced"),
            trace
                .replace("publication=Absent", "publication=Loading")
                .replacen("publication=Loading before", "publication=Absent before", 1),
            trace.replace("Some([0.5, 1])", "Some([0.6, 1])"),
            trace.replace("Some([0.5, 1])", "None"),
            trace.replace(&played, ""),
            trace.replace(&played, &played.replace("id=45", "id=46")),
            trace.replace(&played, &played.replace("Some(42)", "Some(43)")),
            format!("{trace}{dropped}{resumed}"),
        ] {
            assert!(
                check(broken.as_bytes(), Mode::Publication).is_err(),
                "{broken}"
            );
        }
    }

    #[test]
    fn command_acknowledges_only_its_first_observation_and_cannot_prove_a_fade() {
        let issued = FIRST
            .replace("playing=true", "playing=false")
            .replace("Some(42)", "None")
            .replace(
                "Some([0, 1])",
                "None publication=Unknown actual=None key=Revivify",
            );
        let ready = next().replace("playing=true", "playing=true publication=Ready");
        let log = format!("0 Halo Revivify attempt=1 started=1\n{issued}{ready}");
        let report = check(log.as_bytes(), Mode::Publication).unwrap();
        assert_eq!(report.issued_without_readback, 1);
        assert_eq!((report.unconfirmed_hidden, report.hidden), (1, 1));
        assert_eq!(report.max_publish_us, None);
        assert!(check(log.as_bytes(), Mode::Fade).is_err());
        let timed = format!(
            "{}{}",
            issued.replace("seq=1", "seq=1 issued=true qpc_100ns=1000"),
            ready.replace("seq=2", "seq=2 issued=false qpc_100ns=2300")
        );
        assert_eq!(
            check(timed.as_bytes(), Mode::Publication)
                .unwrap()
                .max_publish_us,
            Some(130)
        );
        for invalid in [
            log.replace("started=1", "started=0"),
            log.replace("key=Revivify", "key=Illusion"),
            log.replace("actual=None", "actual=Some([0, 1, 0])"),
            log.replace("attempt=1", "attempt=0"),
            log.replace("started=1", "started=1\n0 Other update"),
            timed.replace("issued=true", "issued=false"),
            timed.replace("issued=false", "issued=true"),
            timed.replace("qpc_100ns=2300", ""),
            timed.replace("qpc_100ns=2300", "qpc_100ns=999"),
            timed.replace("qpc_100ns=1000", "qpc_100ns=0"),
        ] {
            assert!(
                check(invalid.as_bytes(), Mode::Publication).is_err(),
                "{invalid}"
            );
        }
    }

    #[test]
    fn sampling_preserves_counts_and_cannot_skip_pending_publication() {
        let mut trace = format!("{FIRST}{}", next());
        let summary = "0 FX count frame=605 seq=602 quiet=400 throttled=170 limited=30 peak_mm=28.3 owner=11 actor=12 world=3 view=Timeline slot=1 serial=2 model_generation=5 prop=abcd\n";
        trace.push_str(summary);
        let end = summary
            .replace("FX count", "FX end")
            .replace("seq=602", "seq=1202");
        trace.push_str(&end);
        let counts = check(trace.as_bytes(), Mode::Fade).unwrap();
        assert_eq!(
            (counts.quiet, counts.throttled, counts.limited, counts.ended),
            (800, 340, 60, 1)
        );
        assert_eq!(counts.peak_mm, 28.3);
        assert!(check(trace.replace("seq=602", "seq=601").as_bytes(), Mode::Fade).is_err());
        let delayed = next()
            .replace("seq=2", "seq=3")
            .replace("quiet=0", "quiet=1");
        assert!(check(format!("{FIRST}{delayed}").as_bytes(), Mode::Fade).is_err());
        let steady = FIRST
            .replace("[0, 1]", "[1, 1]")
            .replace("Value(0)", "Absent");
        assert!(check(steady.as_bytes(), Mode::Fade).is_err());
        assert!(check(steady.as_bytes(), Mode::Steady).is_ok());
    }

    #[test]
    fn numeric_handle_reuse_cannot_confirm_another_models_pending_sample() {
        for (old, new) in [
            ("serial=2", "serial=3"),
            ("model_generation=5", "model_generation=6"),
            ("actor=12", "actor=13"),
            ("world=3", "world=4"),
            ("view=Timeline", "view=World"),
            ("owner=11", "owner=12"),
            ("slot=1", "slot=2"),
        ] {
            let trace = format!("{FIRST}{}", next().replace(old, new));
            assert!(check(trace.as_bytes(), Mode::Fade).is_err(), "{old}");
        }
    }
    #[test]
    fn pending_pose_is_specific_to_the_delayed_camera() {
        let other = next()
            .replace("views=[true, true]", "views=[true, false]")
            .replace(
                "prop_alpha=[Value(0), Absent]",
                "prop_alpha=[Value(0), Value(0)]",
            )
            .replace("[0, 1]", "[0, 0]");
        let counts = check(format!("{FIRST}{other}").as_bytes(), Mode::Fade).unwrap();
        assert_eq!(counts.published_next_pose, 1);
        assert_eq!(counts.hidden, 2);
        assert_eq!(counts.effect_changes, 0);
        let replaced = format!(
            "{FIRST}{}",
            next().replace("salt=Some(42)", "salt=Some(43)")
        );
        assert_eq!(
            check(replaced.as_bytes(), Mode::Fade)
                .unwrap()
                .effect_changes,
            1
        );
    }
}
