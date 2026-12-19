//! Inventory UI and client-side character representations.
//! No Noesis element is stored in the ECS state or sent to another thread.
use crate::ui::{controls, language};
mod editor;
mod events;
mod fade;
mod masks;
mod noesis;
mod pad;
mod stream;
mod timeline;
mod visibility;
mod wardrobe;

pub(super) use events::take_uses;
pub(crate) use events::{wares, wares_epoch};
pub(crate) use noesis::controller_active;

use crate::{engine::*, equipment, runtime::Live, visibility::View};
use std::collections::HashMap;

/// The Host supplies non-repeating SDL key presses. Retain only the copied
/// value until a UI callback for the same menu and load epoch consumes it.
pub(crate) unsafe extern "C" fn key_down(event: *const gatekit_sdk::Event) {
    if let Some(event) = unsafe { super::plugin::event(event) }
        && event.kind == gatekit_sdk::KEY_DOWN
    {
        let _ = std::panic::catch_unwind(|| crate::ui::key_down(event.value));
    }
}

pub fn install() {
    events::install();
    noesis::install();
}

use masks::Mask;
#[derive(Default)]
struct Record {
    owner: Handle,
    view: View,
    instance: Guid,
    role: Guid,
    root: Option<actor::Identity>,
    seen: bool,
    shape: Name,
    resource: Name,
    phase: Option<i64>,
    #[cfg(feature = "fx-trace")]
    trace: Option<timeline::Trace>,
    shown: bool,
    plan: visibility::Plan,
    speech: timeline::Speech,
    masks: HashMap<Handle, Mask>,
    copies: [editor::CopyModel; 4],
}
type Records = HashMap<Handle, Record>;

#[derive(Default)]
pub struct State {
    previews: Records,
    roles: Records,
    pending_masks: HashMap<Handle, Mask>,
    retiring: props::Retirements,
    preview_ids: Vec<Handle>,
    roster: timeline::Roster,
    owners: Handle,
    fades: fade::Fades,
    reported: u8,
}

impl Drop for State {
    fn drop(&mut self) {
        // A new world may reuse network handles from the previous session.
        // Neither the consumption queue nor its duplicate filter may cross it.
        events::clear_events();
    }
}

impl State {
    /// Keep the preview diagnostics bounded even if another mod repeatedly
    /// replaces a character model. Addresses and user-facing names stay private.
    fn report(&mut self, message: std::fmt::Arguments<'_>) {
        if self.reported < 48 {
            self.reported += 1;
            crate::log(message.to_string());
        }
    }
    pub(in crate::engine) fn masked_in_inventory(
        &self,
        dummy: Handle,
        visual: actor::Part,
    ) -> bool {
        self.previews.get(&dummy).is_some_and(|r| {
            r.view == View::Inventory
                && r.masks
                    .get(&visual.handle)
                    .is_some_and(|mask| mask.holds(visual))
        })
    }
    fn retire(&mut self, w: World, live: &mut Live, h: Handle, r: &mut Record) {
        r.plan.release();
        self.unmask(w, live.types.invisibility, r, true);
        self.clear_copies(w, r);
        if live.subjects.get(&h).is_none_or(|actor| {
            actor.scene.view != r.view || valid(r.owner) && actor.owner != r.owner
        }) {
            return;
        }
        if r.view == View::Direct && w.get(h, live.types.owner) != 0 {
            let actor = live.identify(w, h);
            live.subjects.insert(h, actor);
        } else {
            live.subjects.remove(&h);
        }
    }
    fn sweep(&mut self, w: World, live: &mut Live, roles: bool) {
        let records = if roles { &self.roles } else { &self.previews };
        let stale: Vec<_> = records
            .iter()
            .filter(|(_, r)| !r.seen)
            .map(|(&h, _)| h)
            .collect();
        for h in stale {
            let map = if roles {
                &mut self.roles
            } else {
                &mut self.previews
            };
            if let Some(mut record) = map.remove(&h) {
                self.retire(w, live, h, &mut record);
            }
        }
    }
    pub fn previews(&mut self, w: World, live: &mut Live, equipment: &equipment::State) {
        let t = live.types;
        self.retiring.collect(w, live.world_generation);
        self.collect_masks(w, t.invisibility);
        self.fades.collect();
        // Inspect both component directories in the equipment phase.
        // A fresh mannequin can be ready on any frame following an input.
        self.preview_ids.clear();
        for id in [t.mannequin, t.editor] {
            if id != INVALID_ID {
                w.each(id, |h, _| {
                    if !props::owned(h) {
                        self.preview_ids.push(h)
                    }
                });
            }
        }
        if self.preview_ids.is_empty() && self.previews.is_empty() {
            return;
        }
        for record in self.previews.values_mut() {
            record.seen = false;
        }
        for i in 0..self.preview_ids.len() {
            let h = self.preview_ids[i];
            if self.roles.contains_key(&h)
                || self.previews.get(&h).is_some_and(|r| r.seen)
                || (w.get(h, t.mannequin) == 0 && w.get(h, t.editor) == 0)
            {
                continue;
            }
            let mut actor = live.identify(w, h);
            let view = actor.scene.view;
            if !matches!(view, View::Inventory | View::Editor)
                || actor.owner == h
                || w.get(actor.owner, t.owner) == 0
            {
                continue;
            }
            let mut r = self.previews.remove(&h).unwrap_or_default();
            if r.owner != actor.owner || r.view != view {
                if valid(r.owner) {
                    self.retire(w, live, h, &mut r);
                }
                r = Record {
                    owner: actor.owner,
                    view,
                    ..Record::default()
                };
                self.report(format_args!(
                    "Preview view={} dummy={h:x} owner={:x}",
                    view as u8, actor.owner
                ));
            }
            let root = w.displayed(h);
            actor.scene.attached = root.is_some_and(|v| v.index >= 0);
            let id = root.map(|v| actor::Wearer::new(live, h, actor.owner, v).identity());
            if r.root != id || !actor.scene.attached {
                r.plan.release();
                self.unmask(w, t.invisibility, &mut r, true);
            }
            r.root = id;
            if actor.scene.attached
                && unsafe { w.component::<Equipment>(h, t.equipment).as_ref() }
                    .is_some_and(|eq| eq.slots.valid(256))
            {
                self.dress(w, live, h, &mut r, &mut actor, equipment);
            } else {
                r.plan.release();
                self.unmask(w, t.invisibility, &mut r, true);
                self.clear_copies(w, &mut r);
            }
            actor.last = live.frame;
            r.seen = true;
            self.previews.insert(h, r);
            live.subjects.insert(h, actor);
        }
        self.sweep(w, live, false);
    }
}
