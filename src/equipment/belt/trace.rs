//! State changes and movement have separate retention rules. Every placed
//! target is inspected even when the pose itself will not be written.
use super::*;
use crate::engine::{
    EffectSample, Publication,
    belt::{DisplaySample, Model},
    valid,
};
use crate::visibility::fade::{Fade, Sample};
use std::{
    fmt,
    sync::atomic::{AtomicUsize, Ordering},
};

const STEP: f32 = 0.010;
const MIN_FRAMES: u64 = 30;
const SUMMARY: u64 = 600;
const MOTION_BYTES: usize = 96 * 1024;
static MOTION: AtomicUsize = AtomicUsize::new(0);
const PHASE_GROUPS: usize = 32;
static GROUPS: AtomicUsize = AtomicUsize::new(0);

impl Belt {
    /// A copy can contribute a second group on a cut while already playing.
    /// Both sides spend the same bounded budget. An end cancels the request.
    pub(in crate::equipment) fn snapshot(
        &mut self,
        world: u64,
        owner: Handle,
        actor: Handle,
    ) -> (usize, u8) {
        self.arm(world, owner, actor, &GROUPS)
    }
    fn arm(
        &mut self,
        world: u64,
        owner: Handle,
        actor: Handle,
        budget: &AtomicUsize,
    ) -> (usize, u8) {
        let mut slots = 0;
        for (i, lane) in self.lanes.iter().enumerate() {
            if lane.trace.target.is_some_and(|t| {
                t.world == world
                    && t.effect
                    && t.actor == actor
                    && t.owner == owner
                    && t.slot == i
                    && match t.view {
                        View::World => actor == owner,
                        View::Timeline => actor != owner && self.playing & (1 << i) != 0,
                        _ => false,
                    }
            }) {
                slots |= 8 >> i;
            }
        }
        if slots == 0 {
            return (0, 0);
        }
        let ticket = budget
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                (n < PHASE_GROUPS).then_some(n + 1)
            })
            .ok()
            .map(|n| n + 1);
        // Even at the budget boundary a cut supersedes any pending group.
        for (i, lane) in self.lanes.iter_mut().enumerate() {
            if slots & (8 >> i) != 0 {
                lane.trace.request = ticket;
            }
        }
        (ticket.unwrap_or_default(), slots)
    }
}

/// Record publication before placement, including hidden preparations and
/// children that never reach their first pose. Each row names one model.
pub(super) fn publication(
    loadout: Loadout<'_>,
    subject: &Subject,
    item: &Selection,
    slot: usize,
    child: &Model<'_>,
) {
    const LIMIT: usize = 128;
    static MODELS: AtomicUsize = AtomicUsize::new(0);
    let Some(ids) = child.placement().tokens(4 + slot) else {
        return;
    };
    let n = MODELS.fetch_add(1, Ordering::Relaxed);
    if n == LIMIT {
        crate::log("Belt model log budget reached");
    } else if n < LIMIT {
        let key = if item.effect.is_empty() {
            "-"
        } else {
            &item.effect
        };
        crate::log(format!(
            "Belt model world={} frame={} owner={:x} actor={:x} view={:?} slot={slot} serial={} model_generation={} prop={:x} source={:x} item={} type={:?} key={key} model={:x} skeleton={:x} generation={:x} attached={}",
            ids.world,
            loadout.frame(),
            subject.owner,
            loadout.handle(),
            subject.scene.view,
            child.serial(),
            child.identity().generation(),
            child.handle(),
            item.source,
            item.root,
            item.kind,
            ids.model,
            ids.skeleton,
            ids.generation,
            child.attached,
        ));
    }
}

#[derive(PartialEq, Clone, Copy)]
pub(super) struct Target {
    pub world: u64,
    pub actor: Handle,
    pub owner: Handle,
    pub view: View,
    pub slot: usize,
    pub serial: u64,
    pub model: u64,
    pub prop: Handle,
    pub effect: bool,
}
impl fmt::Display for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "owner={:x} actor={:x} world={} view={:?} slot={} serial={} model_generation={} prop={:x}",
            self.owner,
            self.actor,
            self.world,
            self.view,
            self.slot,
            self.serial,
            self.model,
            self.prop
        )
    }
}
impl Target {
    fn kind(self) -> &'static str {
        if self.effect { "FX" } else { "Belt" }
    }
}
#[derive(Clone, Copy, PartialEq)]
struct State {
    pub views: [bool; 2],
    pub fade: Fade,
    pub model: [Sample; 2],
    pub id: Handle,
    pub salt: Option<u32>,
    pub playing: bool,
    pub issued: bool,
    pub publication: Publication,
    pub override_alpha: Option<[f32; 2]>,
    pub native: [Sample; 2],
    pub located: bool,
}
impl State {
    fn pending(self) -> bool {
        (0..2).any(|i| matches!(self.model[i], Sample::Absent) && self.fade.alpha[i] != 1.)
    }
}

#[derive(Default, Copy, Clone)]
struct Skips {
    quiet: u64,
    throttled: u64,
    limited: u64,
    peak: f32,
}
impl fmt::Display for Skips {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "quiet={} throttled={} limited={} peak_mm={:.3}",
            self.quiet,
            self.throttled,
            self.limited,
            self.peak * 1000.
        )
    }
}
#[derive(Default)]
pub(super) struct Trace {
    request: Option<usize>,
    target: Option<Target>,
    state: Option<State>,
    followup: bool,
    last_point: Vec3,
    last_written: u64,
    frame: u64,
    seq: u64,
    skipped: Skips,
}
#[derive(Clone, Copy)]
struct Sampled {
    frame: u64,
    point: Vec3,
    state: State,
    target: Target,
}
impl Trace {
    fn summary(&mut self, kind: &str) -> Option<String> {
        let target = self.target?;
        let line = format!(
            "{} {kind} frame={} {target} seq={} {}",
            target.kind(),
            self.frame,
            self.seq,
            self.skipped
        );
        self.skipped = Skips::default();
        Some(line)
    }
    pub fn finish(&mut self) {
        if let Some(line) = self.summary("end") {
            crate::log(line)
        }
        *self = Self::default()
    }
    fn sample(
        &mut self,
        s: Sampled,
        budget: &AtomicUsize,
        render: impl FnOnce() -> String,
    ) -> Option<String> {
        let Sampled {
            frame,
            point,
            state,
            target,
        } = s;
        let changed = self.state != Some(state);
        let state_change = changed || self.followup;
        let request = self.request.take().filter(|_| self.target == Some(target));
        let required = state_change || request.is_some();
        self.frame = frame;
        self.target = Some(target);
        self.seq += 1;
        let displacement = point.distance(self.last_point);
        let moved = displacement >= STEP;
        let due = frame.saturating_sub(self.last_written) >= MIN_FRAMES;
        let skip = &mut self.skipped;
        if required || moved && due && budget.load(Ordering::Relaxed) < MOTION_BYTES {
            let mut line = format!(
                "{} pose frame={frame} {target} seq={} {skip} reason={} qpc_100ns={} {}",
                target.kind(),
                self.seq,
                if state_change {
                    "state"
                } else if request.is_some() {
                    "phase"
                } else {
                    "motion"
                },
                crate::engine::profile::counter_time().unwrap_or_default(),
                render()
            );
            if let Some(ticket) = request {
                use fmt::Write;
                let _ = write!(line, " phase_request={ticket}");
            }
            // Account for the largest timestamp prefix and newline.
            let keep = required
                || budget
                    .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                        let total = n + line.len() + 22;
                        (total <= MOTION_BYTES).then_some(total)
                    })
                    .is_ok();
            if keep {
                self.followup = changed && state.pending();
                self.state = Some(state);
                self.last_point = point;
                self.last_written = frame;
                self.skipped = Skips::default();
                return Some(line);
            }
        }
        skip.peak = skip.peak.max(displacement);
        if !moved {
            skip.quiet += 1
        } else if !due {
            skip.throttled += 1
        } else {
            skip.limited += 1
        }
        if skip.quiet + skip.throttled + skip.limited >= SUMMARY {
            return self.summary("count");
        }
        None
    }
    pub fn observe(&mut self, observation: Observation<'_>, drift: impl FnOnce() -> Vec3) {
        let Observation {
            target,
            frame,
            fade,
            views,
            position,
            item,
            halo,
            playing,
            world,
        } = observation;
        if self.target.is_some_and(|old| old != target) {
            self.finish()
        }
        let EffectSample {
            id,
            salt,
            publication,
            override_alpha,
        } = halo.diagnostic(world);
        let display = DisplaySample::read(&world, id);
        let actual = display.map(DisplaySample::position);
        let native = if valid(id) {
            world.fade_samples(id)
        } else {
            [Sample::Unknown; 2]
        };
        let emitter = halo.emitter.map(|p| p.to_array());
        let model = world.fade_samples(target.prop);
        let state = State {
            views,
            fade,
            model,
            id,
            salt,
            playing,
            issued: halo.issued,
            publication,
            override_alpha,
            native,
            located: actual.is_some(),
        };
        let sample = Sampled {
            target,
            state,
            frame,
            point: halo.emitter.unwrap_or(position),
        };
        if let Some(line) = self.sample(sample, &MOTION, || {
            let alpha = fade.alpha;
            let drift = drift().to_array();
            let position = position.to_array();
            if !target.effect {
                return format!("position={position:?} alpha={alpha:?} drift_mm={drift:?} views={views:?}");
            }
            let prop_visual=DisplaySample::read(&world,target.prop).map_or(0,DisplaySample::token);
            let fx_visual=display.map_or(0,DisplaySample::token);
            let before = fade.before.map_or_else(String::new, |p| format!(" before={p:?}"));
            format!(
                "item={} id={id:x} salt={salt:?} playing={playing} views={views:?} key={} \
                 target={position:?} emitter={emitter:?} actual={actual:?} drift_mm={drift:?} \
                 prop_visual={prop_visual:x} fx_visual={fx_visual:x} \
                 attached={} actor_alpha={:?} prop_alpha={model:?} fx_alpha={native:?} \
                 requested={alpha:?} override={override_alpha:?} publication={publication:?} issued={}{before}",
                item.root, item.effect, fade.attached, fade.actor, halo.issued
            )
        }) {
            crate::log(line)
        }
    }
}

pub(super) struct Observation<'a> {
    pub target: Target,
    pub frame: u64,
    pub fade: Fade,
    pub views: [bool; 2],
    pub position: Vec3,
    pub item: &'a Selection,
    pub halo: &'a Halo,
    pub playing: bool,
    pub world: World<'a>,
}

#[cfg(test)]
mod tests {
    use super::*;
    fn input(frame: u64, point: Vec3) -> Sampled {
        Sampled {
            frame,
            point,
            target: Target {
                actor: 2,
                owner: 3,
                world: 1,
                view: View::World,
                slot: 1,
                serial: 4,
                model: 1,
                prop: 5,
                effect: true,
            },
            state: State {
                views: [true; 2],
                fade: Fade {
                    attached: true,
                    before: None,
                    alpha: [1.; 2],
                    actor: [Sample::Absent; 2],
                },
                model: [Sample::Absent; 2],
                id: 6,
                salt: Some(1),
                playing: true,
                issued: false,
                publication: Publication::Ready,
                override_alpha: Some([1.; 2]),
                native: [Sample::Absent; 2],
                located: true,
            },
        }
    }
    #[test]
    fn a_phase_requests_fresh_world_samples_only_once_per_matching_lane() {
        let mut belt = Belt::default();
        let budget = AtomicUsize::new(MOTION_BYTES);
        let groups = AtomicUsize::new(0);
        let sample = |frame, slot| {
            let mut pose = input(frame, Vec3::ZERO);
            pose.target.actor = pose.target.owner;
            pose.target.slot = slot;
            pose
        };
        assert_eq!(belt.arm(1, 3, 3, &groups), (0, 0));
        for (slot, lane) in belt.lanes.iter_mut().enumerate() {
            lane.trace
                .sample(sample(1, slot), &budget, String::new)
                .unwrap();
        }
        assert_eq!(belt.arm(2, 3, 3, &groups), (0, 0));
        assert_eq!(belt.arm(1, 7, 7, &groups), (0, 0));
        assert_eq!(belt.arm(1, 3, 3, &groups), (1, 15));
        for (slot, lane) in belt.lanes.iter_mut().enumerate() {
            let mut current = sample(2, slot);
            if slot == 1 {
                current.state.native[0] = Sample::Value(0.5)
            }
            let line = lane
                .trace
                .sample(current, &budget, || "fresh".into())
                .unwrap();
            assert!(line.contains("fresh phase_request=1"));
            assert!(line.contains(if slot == 1 {
                "reason=state"
            } else {
                "reason=phase"
            }));
            current.frame = 3;
            assert!(lane.trace.sample(current, &budget, || panic!()).is_none());
        }
        belt.lanes[2].trace.target.as_mut().unwrap().view = View::Timeline;
        assert_eq!(belt.arm(1, 3, 3, &groups), (2, 13));
        assert_eq!(belt.arm(1, 3, 3, &groups), (3, 13));
        let mut replacement = sample(4, 0);
        replacement.target.model += 1;
        assert!(
            belt.lanes[0]
                .trace
                .sample(replacement, &budget, || panic!())
                .is_none()
        );
        let row = belt.lanes[3]
            .trace
            .sample(sample(4, 3), &budget, String::new)
            .unwrap();
        assert!(row.contains("quiet=1") && row.contains("phase_request=3"));
        assert_eq!(belt.arm(1, 3, 3, &groups), (4, 13));
        groups.store(PHASE_GROUPS, Ordering::Relaxed);
        assert_eq!(belt.arm(1, 3, 3, &groups), (0, 13));
        assert!(
            belt.lanes[3]
                .trace
                .sample(sample(5, 3), &budget, || panic!())
                .is_none()
        );
        assert_eq!(budget.load(Ordering::Relaxed), MOTION_BYTES);
    }

    #[test]
    fn a_copy_spends_the_same_budget_on_playing_effects_only() {
        let budget = AtomicUsize::new(MOTION_BYTES);
        let groups = AtomicUsize::new(PHASE_GROUPS - 2);
        let mut belt = Belt::default();
        let mut original = input(1, Vec3::ZERO);
        original.target.actor = 3;
        belt.lanes[1]
            .trace
            .sample(original, &budget, String::new)
            .unwrap();
        assert_eq!(belt.arm(1, 3, 3, &groups), (PHASE_GROUPS - 1, 4));
        let mut copy = Belt::default();
        let mut next = input(1, Vec3::ZERO);
        next.target.view = View::Timeline;
        copy.lanes[1]
            .trace
            .sample(next, &budget, String::new)
            .unwrap();
        assert_eq!(copy.arm(1, 3, 2, &groups), (0, 0));
        copy.playing = 1 << 1;
        assert_eq!(copy.arm(1, 3, 4, &groups), (0, 0));
        assert_eq!(copy.arm(1, 3, 2, &groups), (PHASE_GROUPS, 4));
        next.frame += 1;
        let row = copy.lanes[1]
            .trace
            .sample(next, &budget, String::new)
            .unwrap();
        assert!(
            row.contains("reason=phase") && row.ends_with(&format!("phase_request={PHASE_GROUPS}"))
        );
        assert_eq!(copy.arm(1, 3, 2, &groups), (0, 4));
        assert_eq!(groups.load(Ordering::Relaxed), PHASE_GROUPS);
    }

    #[test]
    fn camera_and_publication_changes_bypass_motion_budget() {
        let mut trace = Trace::default();
        let budget = AtomicUsize::new(MOTION_BYTES);
        let mut s = input(1, Vec3::ZERO);
        let mut prior = 0;
        for frame in 1..=15 {
            s.frame = frame;
            match frame {
                1 => {}
                2 => s.state.views[1] = false,
                3 => s.state.fade.actor[0] = Sample::Value(0.99999),
                4 => s.state.fade.alpha[0] = 0.99999,
                5 => {} // The immediate readback is required even when unchanged.
                6 => s.state.model[0] = Sample::Value(0.99999),
                7 => s.state.override_alpha = Some(s.state.fade.alpha),
                8 => s.state.salt = Some(2),
                9 => s.state.playing = false,
                10 => s.state.id += 1,
                11 => s.state.fade.attached = false,
                12 => s.state.located = false,
                13 => s.state.publication = Publication::Loading,
                14 => s.state.fade.before = Some([Sample::Value(0.); 2]),
                15 => s.state.issued = true,
                _ => unreachable!(),
            }
            let line = trace.sample(s, &budget, String::new).unwrap();
            assert!(line.contains("reason=state"));
            let stamp = line
                .split_ascii_whitespace()
                .find_map(|s| s.strip_prefix("qpc_100ns="))
                .unwrap()
                .parse::<u64>()
                .unwrap();
            assert!(stamp > 0 && stamp >= prior);
            prior = stamp;
        }
        assert_eq!(budget.load(Ordering::Relaxed), MOTION_BYTES);
        assert!(
            trace
                .sample(s, &budget, || panic!("idle record formatted"))
                .is_none()
        );
    }

    #[test]
    fn movements_are_relative_to_last_retained_target_and_all_skips_are_visible() {
        let mut trace = Trace::default();
        let budget = AtomicUsize::new(0);
        let sample = |frame, mm: f32| input(frame, Vec3::X * (mm * 0.001));
        assert!(trace.sample(sample(1, 0.), &budget, String::new).is_some());
        assert!(trace.sample(sample(2, 1.), &budget, String::new).is_none());
        assert!(trace.sample(sample(3, 16.), &budget, String::new).is_none());
        let row = trace.sample(sample(31, 12.), &budget, String::new).unwrap();
        assert!(row.contains("seq=4 quiet=1 throttled=1 limited=0 peak_mm=16.000 reason=motion"));
        assert!(budget.load(Ordering::Relaxed) > 0);
        budget.store(MOTION_BYTES, Ordering::Relaxed);
        assert!(
            trace
                .sample(sample(65, 24.), &budget, String::new)
                .is_none()
        );
        let end = trace.summary("end").unwrap();
        assert!(end.contains("FX end frame=65"));
        assert!(end.contains("seq=5 quiet=0 throttled=0 limited=1 peak_mm=12.000"));
        assert!(trace.summary("end").unwrap().contains("limited=0"));
    }
    #[test]
    fn ten_minutes_of_stationary_poses_retain_periodic_counts() {
        let budget = AtomicUsize::new(0);
        let mut trace = Trace::default();
        trace
            .sample(input(0, Vec3::ZERO), &budget, String::new)
            .unwrap();
        let mut bytes = 0;
        for frame in 1..=36000 {
            let p = Vec3::X * 0.004 * (frame as f32 * 0.05).sin();
            let line = trace.sample(input(frame, p), &budget, || panic!("noise formatted"));
            if frame % SUMMARY == 0 {
                let row = line.unwrap();
                assert!(row.contains("FX count") && row.contains("quiet=600"));
                bytes += row.len() + 22;
            } else {
                assert!(line.is_none())
            }
        }
        assert_eq!(trace.seq, 36001);
        assert!(bytes < 16 * 1024);
    }

    #[test]
    #[ignore = "Set VE_FX_STEADY to a full, unsampled single-effect log with both cameras at full opacity"]
    fn replay_model_motion() {
        use std::{
            env,
            fs::File,
            io::{BufRead, BufReader},
        };
        let mut trace = Trace::default();
        let budget = AtomicUsize::new(0);
        let mut retained = 0;
        let mut bytes = 0;
        let mut original = 0;
        let mut first = None;
        for line in
            BufReader::new(File::open(env::var_os("VE_FX_STEADY").unwrap()).unwrap()).lines()
        {
            let line = line.unwrap();
            if !line.contains(" FX pose ") {
                continue;
            }
            assert!(
                line.contains("views=[true, true]")
                    && line.contains("actor_alpha=[Absent, Absent]")
                    && line.contains("prop_alpha=[Absent, Absent]")
                    && line.contains("requested=[1.0, 1.0]")
            );
            let fields = |key: &str| {
                line.split_ascii_whitespace()
                    .find_map(|v| v.strip_prefix(key))
                    .unwrap()
                    .to_owned()
            };
            let binding = (
                fields("actor="),
                fields("prop="),
                fields("id="),
                fields("serial="),
                fields("model_generation="),
            );
            assert_eq!(first.get_or_insert_with(|| binding.clone()), &binding);
            let frame = fields("frame=").parse().unwrap();
            assert!(trace.seq == 0 || trace.frame + 1 == frame);
            let values = line
                .split_once("target=[")
                .unwrap()
                .1
                .split_once(']')
                .unwrap()
                .0;
            let point = values
                .split(',')
                .map(|x| x.trim().parse().unwrap())
                .collect::<Vec<f32>>();
            let mut s = input(frame, Vec3::from_slice(&point));
            s.state.playing = fields("playing=") == "true";
            s.state.located = fields("actual=") != "None";
            s.state.salt = s.state.playing.then_some(0);
            s.state.override_alpha = s.state.playing.then_some([1.; 2]);
            original += line.len() + 1;
            if let Some(row) = trace.sample(s, &budget, || {
                line.split_once(" item=").unwrap().1.to_owned()
            }) {
                retained += 1;
                bytes += row.len() + 22;
            }
        }
        assert!(trace.seq >= SUMMARY);
        eprintln!(
            "model-motion replay observations={} retained={retained} input_bytes={original} estimated_bytes={bytes}",
            trace.seq
        );
        assert!(bytes < original / 4);
    }
}
