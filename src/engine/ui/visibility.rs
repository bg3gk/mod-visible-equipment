//! Sample a role and every published child in one pass. Keep the native
//! pieces here. Only immutable identities and visibility reach the policy.
use super::{Record, State, editor::CopyModel, masks};
use crate::{
    engine::{actor::Part, ecs::ComponentState, *},
    equipment::previews::{
        self,
        visibility::{Row, Source, Writes},
    },
    runtime::{Live, Subject},
    visibility::View,
};
pub(super) use previews::visibility::Plan;
use std::collections::HashMap;

#[derive(Debug, PartialEq, Eq, Hash)]
pub(super) enum Gap {
    Unknown,
    Expired,
    Absent,
    Loading,
    Alias,
    Detached {
        model: usize,
        resource: usize,
        scene: usize,
    },
    Foreign {
        model: usize,
        resource: usize,
        scene: usize,
    },
}

impl Gap {
    fn missing(state: Option<ComponentState>) -> Self {
        match state {
            None => Self::Unknown,
            Some(ComponentState::Expired) => Self::Expired,
            Some(ComponentState::Absent) => Self::Absent,
            Some(ComponentState::Present(_)) => Self::Loading,
        }
    }
    pub(super) fn uncertain(&self) -> bool {
        matches!(self, Self::Unknown | Self::Loading | Self::Alias)
    }
}

fn membership(parent: &Visual, child: &Visual) -> Result<(), Gap> {
    if std::ptr::eq(parent, child) {
        Err(Gap::Alias)
    } else if child.index < 0 {
        Err(Gap::Detached {
            model: child.key(),
            resource: child.resource,
            scene: child.scene,
        })
    } else if parent.index < 0 || parent.scene == 0 || child.scene != parent.scene {
        Err(Gap::Foreign {
            model: child.key(),
            resource: child.resource,
            scene: child.scene,
        })
    } else {
        Ok(())
    }
}

// Resolve the usual case once. A failed lookup needs the ECS state to
// distinguish an expired entity from an incomplete publication.
pub(super) fn publication<'a>(w: &'a World<'_>, h: Handle) -> Result<&'a Visual, Gap> {
    if !valid(h) {
        return Err(Gap::Absent);
    }
    w.displayed(h)
        .ok_or_else(|| Gap::missing(w.component_state(h, w.ty("ls::VisualComponent"))))
}
pub(super) fn member<'a>(w: &'a World, parent: &Visual, h: Handle) -> Result<&'a Visual, Gap> {
    let child = publication(w, h)?;
    membership(parent, child)?;
    Ok(child)
}

struct Piece {
    slot: usize,
    part: Part,
    sheathed: bool,
}

struct Reader<'a> {
    world: World<'a>,
    live: &'a Live,
    role: Handle,
    owner: Handle,
    source: Source,
}

impl Reader<'_> {
    fn read(
        &self,
        copies: &[CopyModel; 4],
        masks: &HashMap<Handle, masks::Mask>,
        mut visit: impl FnMut(Piece),
    ) -> Option<[Row; 4]> {
        let w = self.world;
        let t = self.live.types;
        let gear = if self.source == Source::Owner {
            self.live.gear(w, self.owner)
        } else {
            [0; 4]
        };
        let eq = t.equipment_data(w, self.role)?;
        let root = w
            .displayed(self.role)
            .filter(|v| v.index >= 0 && v.scene != 0)?;
        let parent = Part::new(self.role, root);
        Some(std::array::from_fn(|i| {
            let slot = eq.slot(i as u8 + 3, 128);
            let local = slot.map(|s| s.item);
            let item = self.source.resolve(gear[i], local);
            let mut row = Row::new(item, local);
            let accepts = self.source.accepts(item, local);
            if !accepts && !valid(item) {
                return row;
            }
            let parts = slot.filter(|_| accepts).map_or(&[][..], |s| s.parts());
            let mut unresolved = false;
            row.native =
                SlotVisual::sample_parts(self.owner, Some(parent), parts, |index, handle| {
                    let child = member(&w, root, handle).inspect_err(|gap| {
                        if gap.uncertain() {
                            row.unresolved();
                            unresolved = true;
                        }
                    })?;
                    let part = Part::new(handle, child);
                    let (before, owned) =
                        masks::inspect(w, t.invisibility, part, masks.get(&handle));
                    let sheathed = root
                        .link(child)
                        .is_some_and(|a| a.target.text().contains("Sheath"));
                    row.piece(index, sheathed, before, owned);
                    visit(Piece {
                        slot: i,
                        part,
                        sheathed,
                    });
                    Ok::<_, Gap>(part)
                });
            if valid(item) && !unresolved && !row.native.displayed() {
                row.private = copies[i].observed(w, self.live, item);
            }
            row
        }))
    }
}

impl State {
    pub(super) fn dress(
        &mut self,
        w: World,
        live: &Live,
        h: Handle,
        r: &mut Record,
        actor: &mut Subject,
        equipment: &crate::equipment::State,
    ) {
        let ty = live.types.invisibility;
        let source = Source::for_actor(actor);
        if source == Source::HideAll {
            r.plan.release();
        }
        let reader = Reader {
            world: w,
            live,
            role: h,
            owner: actor.owner,
            source,
        };
        let mut pieces = Vec::new();
        let Some(rows) = (source != Source::Release)
            .then(|| reader.read(&r.copies, &r.masks, |p| pieces.push(p)))
            .flatten()
        else {
            r.plan.release();
            self.unmask(w, ty, r, true);
            self.clear_copies(w, r);
            return;
        };
        let decision = if source == Source::HideAll {
            None
        } else {
            r.plan.decide(live, h, actor, &rows, || {
                reader.read(&r.copies, &r.masks, |_| {})
            })
        };
        if decision.is_none() && source != Source::HideAll {
            r.plan.release();
        } else if actor.scene.view == View::Timeline
            && source == Source::Owner
            && let Some((ready, slots)) =
                super::wardrobe::read(w, live, h, actor.owner, r.plan.items)
        {
            actor.scene.wardrobe_ready = ready;
            r.plan.missing = previews::supplement(actor, slots, r.plan.choices);
        }
        let mut writes = [Writes::default(); 4];
        for p in &pieces {
            if !previews::mask(actor, r.plan.choices[p.slot]).accepts(p.sheathed) {
                continue;
            }
            let hidden = self.hide(w, ty, r, p.part);
            if hidden && p.sheathed {
                writes[p.slot].applied(false);
            }
        }
        let restored = self.unmask(w, ty, r, false);
        if !restored.is_empty() {
            for p in &pieces {
                if p.sheathed && restored.contains(&p.part) {
                    writes[p.slot].applied(true);
                }
            }
        }
        self.preview_copies(w, live, h, r, actor, equipment);
        if let Some(decision) = decision {
            r.plan.confirm(decision, &rows, writes, || {
                reader.read(&r.copies, &r.masks, |_| {})
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "release comparison of active preview parts, excluding native lookup and mask I/O"]
    fn preview_publication_timings() {
        use std::{hint::black_box, time::Instant};
        const N: usize = 16_384;
        let root = Visual {
            scene: 2,
            ..Visual::default()
        };
        let children: [_; 8] = std::array::from_fn(|i| Visual {
            scene: 2,
            resource: 10 + i,
            ..Default::default()
        });
        let parent = Some(Part::new(1, &root));
        let sample = |checked: bool| {
            let start = Instant::now();
            for _ in 0..N {
                for h in [10, 12, 14, 16] {
                    let pair = [h, h + 1];
                    let get = |handle| black_box(&children[(handle - 10u64) as usize]);
                    let slot = if checked {
                        SlotVisual::sample_parts(1, parent, &pair, |_, handle| {
                            let v = get(handle);
                            membership(black_box(&root), v)?;
                            Ok::<_, Gap>(Part::new(handle, v))
                        })
                    } else {
                        SlotVisual::sample(1, parent, &pair, |handle| {
                            let v = get(handle);
                            (!std::ptr::eq(black_box(&root), v)).then(|| Part::new(handle, v))
                        })
                    };
                    black_box(slot);
                }
            }
            start.elapsed().as_secs_f64() * 1e9 / N as f64
        };
        sample(false);
        sample(true);
        for i in 0..5 {
            let mut times = [sample(i % 2 != 0), sample(i % 2 == 0)];
            if i % 2 != 0 {
                times.reverse();
            }
            let [pointer, scene] = times;
            println!(
                "preview slots=4 parts=8 samples={N} pair={i} pointer_ns={pointer:.2} scene_ns={scene:.2} delta_ns={:.2}",
                scene - pointer
            );
        }
    }

    #[test]
    fn no_pending_or_detached_part_can_publish_a_model() {
        let root = Visual {
            scene: 2,
            ..Default::default()
        };
        let mut v = Visual {
            scene: 2,
            resource: 1,
            ..Default::default()
        };
        let sample = |result: Result<&Visual, Gap>| {
            SlotVisual::sample_parts(1, Some(Part::new(3, &root)), &[7], |_, h| {
                let child = result.as_ref()?;
                membership(&root, child).expect("only final visual is eligible");
                Ok::<_, &Gap>(Part::new(h, child))
            })
        };
        let stages = [
            Gap::missing(None),
            Gap::missing(Some(ComponentState::Expired)),
            Gap::missing(Some(ComponentState::Absent)),
            Gap::missing(Some(ComponentState::Present(42))),
            membership(&root, &root).unwrap_err(),
        ];
        assert_eq!(
            stages.each_ref().map(Gap::uncertain),
            [true, false, false, true, true]
        );
        let mut pending = stages.map(|g| sample(Err(g))).to_vec();
        v.index = -1;
        pending.push(sample(Err(membership(&root, &v).unwrap_err())));
        v.resource = 2;
        pending.push(sample(Err(membership(&root, &v).unwrap_err())));
        v.index = 0;
        v.scene = 3;
        pending.push(sample(Err(membership(&root, &v).unwrap_err())));
        v.scene = 2;
        let displayed = sample(Ok(&v));
        assert!(displayed.displayed());
        for (i, state) in pending.iter().enumerate() {
            assert!(!state.displayed());
            assert!(state != &displayed);
            assert!(!pending[..i].contains(state));
        }
    }
}
