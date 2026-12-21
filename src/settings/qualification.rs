//! Private owner operations for isolated qualification worlds.
use super::*;
use std::fmt::Write;

/// Bind selectors to the observed actor UUID. A roster reorder must never
/// redirect an edit to a different actor.
#[derive(Default)]
pub(super) struct Selection {
    last: u32,
    first: u32,
    actors: Vec<String>,
    epoch: u64,
    revision: u64,
}

impl Config {
    fn report_actor(&self, id: &str) -> String {
        let choice = self.settings.choice(id);
        let effective = self.settings.get(id);
        format!(
            "actor={id} party={} raw_ranged={:?} raw_melee={:?} raw_belt={:?} ranged={:?} melee={:?} belt={}",
            self.actors.party.contains(id),
            choice.modes[2],
            choice.modes[0],
            choice.belt,
            effective.modes[2],
            effective.modes[0],
            effective.belt
        )
    }

    fn list_targets(&mut self) -> Result<String, &'static str> {
        const CAP: usize = 64;
        let first = self
            .selection
            .last
            .checked_add(4)
            .ok_or("selectors exhausted")?;
        let actors: Vec<_> = self
            .actors
            .party
            .iter()
            .chain(
                self.actors
                    .names
                    .keys()
                    .filter(|id| !self.actors.party.contains(*id)),
            )
            .filter(|id| uuid(id))
            .take(CAP)
            .cloned()
            .collect();
        let last = first
            .checked_add(actors.len() as u32 * 4)
            .ok_or("selectors exhausted")?;
        let mut report = format!(
            "roster={} listed={} profile_melee={:?} profile_published={} save_loaded={} save_published={}",
            self.actors.names.len(),
            actors.len(),
            self.settings.modes[0],
            self.profile.published(),
            self.save.loaded,
            self.save.published()
        );
        for (i, id) in actors.iter().enumerate() {
            let base = first + i as u32 * 4;
            write!(
                report,
                "\nVE target generation={} inspect={base} a={} b={} clear={} {}",
                self.host_generation,
                base + 1,
                base + 2,
                base + 3,
                self.report_actor(id)
            )
            .unwrap();
        }
        self.selection = Selection {
            last,
            first,
            actors,
            epoch: self.epoch,
            revision: self.revision,
        };
        Ok(report)
    }
    fn request(&mut self, generation: u64, selector: u32) -> Result<String, &'static str> {
        if !self.host_active || self.host_generation != generation || self.pending.is_some() {
            return Err("world unavailable");
        }
        match selector {
            0 => return Err("unknown selector"),
            1 => return self.list_targets(),
            2 | 3 => {
                if !self.profile.published() {
                    return Err("profile unavailable or pending");
                }
                self.settings.modes[0] = if selector == 2 {
                    Mode::Visible
                } else {
                    Mode::Hidden
                };
                self.changed();
                return Ok(format!(
                    "profile_melee={:?} profile_published={}",
                    self.settings.modes[0],
                    self.profile.published()
                ));
            }
            _ => {}
        }
        let selection = &self.selection;
        if selection.epoch != self.epoch || selection.revision != self.revision {
            return Err("stale selection");
        }
        let offset = selector
            .checked_sub(selection.first)
            .ok_or("expired selector")?;
        let id = selection
            .actors
            .get((offset / 4) as usize)
            .ok_or("unknown selector")?
            .clone();
        if !self.actors.names.contains_key(&id) {
            return Err("actor left roster");
        }
        let action = offset % 4;
        if action != 0 {
            if !self.save.loaded {
                return Err("save unavailable");
            }
            let mut pref = Preference::default();
            if action != 3 {
                pref.modes[2] = Some(if action == 1 {
                    Mode::Visible
                } else {
                    Mode::Hidden
                });
                pref.belt = Some(action == 1);
            }
            if !self.edit_actor(&id, pref) {
                return Err("actor edit refused");
            }
        }
        Ok(format!(
            "{} save_published={}",
            self.report_actor(&id),
            self.save.published()
        ))
    }
}

pub(crate) fn research(generation: u64, value: u64) {
    let result = u32::try_from(value)
        .map_err(|_| "invalid selector")
        .and_then(|selector| {
            CURRENT
                .try_lock()
                .map_err(|_| "settings busy")?
                .request(generation, selector)
        });
    let message = match result {
        Ok(result) => format!("accepted=true {result}"),
        Err(reason) => format!("accepted=false reason={reason}"),
    };
    crate::log(format!(
        "VE research generation={generation} selector={value} {message}"
    ));
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn owner_selectors_expire_on_edit_withdrawal_or_world_change() {
        let id = "fbce382a-8223-413b-a64b-d94834845626";
        let mut cfg = Config::default();
        assert!(cfg.world_enter(3, None));
        assert!(cfg.request(3, 1).is_err());
        cfg.apply_world();
        cfg.actors.names.insert(id.into(), String::new());
        cfg.request(3, 1).unwrap();
        let first = cfg.selection.first;
        assert!(cfg.request(2, first + 1).is_err());
        assert!(cfg.request(3, first + 1).is_err());
        cfg.save.loaded = true;
        cfg.request(3, first + 1).unwrap();
        assert_eq!(cfg.settings.choice(id).modes[2], Some(Mode::Visible));
        assert_eq!(cfg.settings.choice(id).modes[0], None);
        assert!(cfg.request(3, first + 2).is_err());
        cfg.request(3, 1).unwrap();
        let second = cfg.selection.first;
        cfg.request(3, second + 2).unwrap();
        assert_eq!(cfg.settings.choice(id).modes[2], Some(Mode::Hidden));
        cfg.request(3, 1).unwrap();
        let third = cfg.selection.first;
        cfg.actors.names.clear();
        assert!(cfg.request(3, third + 3).is_err());
        cfg.world_leave(3);
        assert!(cfg.request(3, 1).is_err());
    }
}
