//! Single-character control. Hiding the photo subject retires its props.
//! A zero override during release cannot prove a live camera fade.
use super::{Counts, History, Lifetimes, Result, Target, field, handle};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub(super) struct Cycle {
    world: u64,
    owner: u64,
    actor: u64,
    roots: String,
    serials: BTreeSet<u64>,
    effects: BTreeSet<u64>,
    passes: usize,
    empty: bool,
    retired: bool,
}

impl Cycle {
    pub(super) fn observe(
        &mut self,
        line: &str,
        history: &BTreeMap<Target, History>,
        lifetimes: &Lifetimes,
    ) -> Result<()> {
        if self.passes == 4 {
            return Ok(());
        }
        if self.empty && line.contains(" Belt lifetime ") {
            let expected = format!("{}/{}", self.serials.len(), self.effects.len());
            if field(line, "world=")?.parse::<u64>()? == self.world
                && field(line, "registered=")? == expected
                && field(line, "gone=")? == expected
                && field(line, "submitted=")? == expected
                && field(line, "pending=")? == "0"
                && field(line, "replaced=")? == "0/0"
            {
                self.retired = true;
            }
        }
        if !line.contains(" Belt state ") {
            return Ok(());
        }
        let photo = matches!(self.passes, 1 | 2);
        let view = field(line, "view=")?;
        if view != if photo { "Photo" } else { "World" } {
            return Ok(());
        }
        let world = field(line, "world=")?.parse::<u64>()?;
        let owner = handle(line, "owner=")?;
        let actor = handle(line, "actor=")?;
        let roots = field(line, "roots=")?;
        let playing = field(line, "playing=")?;
        let selected = field(line, "selected=")?;
        if self.passes != 0 && (world != self.world || owner != self.owner)
            || photo == (owner == actor)
            || self.passes == 2 && actor != self.actor
        {
            return Err("Changed world, owner or photo copy in single-character control".into());
        }
        if self.passes == 2 && selected == "0000" {
            if playing != "0000"
                || field(line, "props=")? != "0"
                || field(line, "placed=")? != "0000"
                || history
                    .iter()
                    .any(|(t, h)| self.effects.contains(&t.serial) && h.seq != 0)
            {
                return Err("Photo attachment still active".into());
            }
            self.empty = true;
            return Ok(());
        }
        if self.passes == 2 && !self.empty {
            return Ok(());
        }
        if self.passes == 2 && !self.retired {
            return Err("Missing retirement before showing the photo subject".into());
        }
        if playing == "0000"
            || playing != field(line, "requested_fx=")?
            || selected != field(line, "placed=")?
            || selected != field(line, "resource=")?
        {
            return Ok(());
        }
        if self.passes == 0 {
            self.world = world;
            self.owner = owner;
            self.roots = roots.to_owned();
        } else if self.roots != roots {
            return Err("Different belt selection".into());
        }
        let serials = line
            .split_once("serials=[")
            .and_then(|(_, r)| r.split_once(']'))
            .ok_or("Missing serials")?
            .0;
        let slots = serials
            .split(',')
            .map(|s| s.trim().parse::<u64>())
            .collect::<std::result::Result<Vec<_>, _>>()?;
        if slots.len() != 4
            || playing.len() != 4
            || selected.len() != 4
            || field(line, "props=")?.parse::<usize>()? != slots.iter().filter(|&&s| s != 0).count()
        {
            return Err("Invalid belt lanes".into());
        }
        for (slot, serial) in slots.into_iter().enumerate() {
            if (selected.as_bytes()[slot] == b'1') != (serial != 0)
                || serial != 0 && !self.serials.insert(serial)
            {
                return Err("Missing or reused prop registration".into());
            }
            if playing.as_bytes()[slot] == b'1' {
                if serial == 0
                    || !history.iter().any(|(t, h)| {
                        t.serial == serial
                            && t.world == world
                            && t.owner == owner
                            && t.actor == actor
                            && t.view == view
                            && usize::from(t.slot) == slot
                            && h.playing
                            && lifetimes.active(t, h.id)
                    })
                {
                    return Err("Missing matching playback".into());
                }
                self.effects.insert(serial);
            }
        }
        self.actor = actor;
        self.passes += 1;
        Ok(())
    }
    pub(super) fn verify(&self, counts: &Counts) -> Result<()> {
        if self.passes != 4 || !self.retired || counts.unresolved_playback != 0 {
            return Err("Missing complete world, photo, hide, show and return cycle".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Mode, check};

    #[test]
    fn photo_control_needs_fresh_attachments_and_confirmed_retirement() {
        let mut trace = String::new();
        for (serial, view, actor) in [
            (1, "World", 11),
            (2, "Photo", 12),
            (3, "Photo", 12),
            (4, "World", 11),
        ] {
            let target = format!("world=3 owner=11 actor={actor} view={view}");
            let item = format!(
                "{target} slot=0 serial={serial} model_generation=1 prop=42 quiet=0 throttled=0 limited=0 peak_mm=0"
            );
            for (seq, playing) in [(1, false), (2, true)] {
                let (salt, alpha) = if playing {
                    ("Some(0)", "Some([1, 1])")
                } else {
                    ("None", "None")
                };
                trace.push_str(&format!("0 FX pose {item} seq={seq} frame={seq} reason=state id=45 salt={salt} playing={playing} views=[true, true] attached=true actor_alpha=[Absent, Absent] prop_alpha=[Absent, Absent] requested=[1, 1] override={alpha}\n"));
            }
            trace.push_str(&format!("0 Belt state {target} roots=a,-,-,- selected=1000 requested_fx=1000 props=1 placed=1000 resource=1000 playing=1000 serials=[{serial}, 0, 0, 0]\n"));
            if serial < 4 {
                trace.push_str(&format!("0 FX end {item} seq=2 frame=2\n"));
            }
            if serial == 2 {
                trace.push_str(&format!("0 Belt state {target} roots=-,-,-,- selected=0000 props=0 placed=0000 playing=0000\n"));
                trace.push_str("0 Belt lifetime world=3 registered=2/2 submitted=2/2 gone=2/2 pending=0 replaced=0/0\n");
            }
        }
        let counts = check(trace.as_bytes(), Mode::Photo).unwrap();
        assert_eq!(
            (
                counts.unpublished,
                counts.published,
                counts.max_publish_frames
            ),
            (4, 4, 1)
        );
        assert!(check(trace.as_bytes(), Mode::Fade).is_err());
        for boundary in [
            "1 Belt retired world=3 frame=2 actor=11 owner=11 slot=0 serial=1 kind=effect handle=45 submitted=true status=Gone",
            "1 Campaign leave generation=10",
        ] {
            let stale = trace.replacen("0 Belt state", &format!("{boundary}\n0 Belt state"), 1);
            assert!(check(stale.as_bytes(), Mode::Photo).is_err());
        }
        for (from, to) in [
            ("gone=2/2", "gone=2/1"),
            ("pending=0", "pending=1"),
            ("serials=[3", "serials=[2"),
            ("actor=12", "actor=11"),
            ("FX end", "FX count"),
            (" playing=true", " playing=false"),
        ] {
            assert!(
                check(trace.replace(from, to).as_bytes(), Mode::Photo).is_err(),
                "{from}"
            );
        }
    }
}
