//! A character can receive its four child visuals in different updates.
//! Report changes to their individual states, independent of pose sampling.
use super::*;

const LIMIT: usize = 32 * 1024;
const PREFIX: usize = 22; // decimal tick count, space and newline

#[derive(Default)]
pub(in crate::equipment) struct Reports {
    bytes: usize,
}

#[derive(PartialEq)]
struct Status {
    view: View,
    handles: [Handle; 4],
    sources: [Handle; 4],
    serials: [u64; 4],
    selected: u8,
    requested_fx: u8,
    resources: u8,
    placed: u8,
    playing: u8,
}

pub(super) struct Snapshot {
    status: Status,
    roots: [String; 4],
}

fn lanes(mask: u8) -> u8 {
    // Print the first slot on the left, in inventory priority order.
    mask.reverse_bits() >> 4
}

impl Reports {
    pub(in crate::equipment) fn observe(
        &mut self,
        belt: &mut Belt,
        live: &Live,
        actor: Handle,
        owner: Handle,
    ) {
        if let Some(line) = self.change(belt, live, actor, owner) {
            crate::log(line);
        }
    }

    fn change(
        &mut self,
        belt: &mut Belt,
        live: &Live,
        actor: Handle,
        owner: Handle,
    ) -> Option<String> {
        if self.bytes >= LIMIT {
            return None;
        }
        if belt.reported.is_none()
            && (belt.lanes.iter().all(|c| c.item.is_none())
                || !cfg!(feature = "fx-trace")
                    && ![actor, owner]
                        .iter()
                        .any(|h| live.subjects.get(h).is_some_and(|s| s.member)))
        {
            return None;
        }
        let mut status = Status {
            view: belt.view,
            handles: [0; 4],
            sources: [0; 4],
            serials: [0; 4],
            selected: 0,
            requested_fx: 0,
            resources: 0,
            placed: belt.placed,
            playing: belt.playing,
        };
        let mut roots = ["-"; 4];
        for (i, c) in belt.lanes.iter().enumerate() {
            if let Some(item) = &c.item {
                status.selected |= 1 << i;
                status.sources[i] = item.source;
                roots[i] = &item.root;
                if !item.effect.is_empty() {
                    status.requested_fx |= 1 << i;
                }
                if let Some(prop) = &c.prop {
                    status.handles[i] = prop.handle();
                    status.serials[i] = prop.serial();
                    status.resources |= belt.resources & (1 << i);
                }
            }
        }
        if belt.reported.as_ref().is_some_and(|last| {
            last.status == status && last.roots.each_ref().map(String::as_str) == roots
        }) {
            return None;
        }
        let line = format!(
            "Belt state world={} frame={} actor={actor:x} owner={owner:x} view={:?} selected={:04b} resource={:04b} placed={:04b} props={} requested_fx={:04b} playing={:04b} roots={} handles={:x?} sources={:x?} serials={:?}",
            live.world_generation,
            live.frame,
            status.view,
            lanes(status.selected),
            lanes(status.resources),
            lanes(status.placed),
            status.placed.count_ones(),
            lanes(status.requested_fx),
            lanes(status.playing),
            roots.join(","),
            status.handles,
            status.sources,
            status.serials
        );
        const END: &str = "Belt state log budget reached";
        if self.bytes + PREFIX + line.len() + PREFIX + END.len() > LIMIT {
            self.bytes = LIMIT;
            return Some(END.into());
        }
        self.bytes += PREFIX + line.len();
        belt.reported = (status.selected != 0).then(|| Snapshot {
            status,
            roots: roots.map(str::to_owned),
        });
        Some(line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::equipment::rules::Rule;

    fn setup() -> (Reports, Live, Belt) {
        let mut live = Live {
            world_generation: 7,
            ..Live::default()
        };
        live.subjects.insert(
            1,
            Subject {
                member: true,
                ..Subject::default()
            },
        );
        let mut belt = Belt::default();
        for (i, c) in belt.lanes.iter_mut().enumerate() {
            c.item = Some(Selection {
                source: 1,
                instance: String::new(),
                root: format!("00000000-0000-0000-0000-{i:012}"),
                effect: if i == 1 {
                    "VE_ScrollHalo_Revivify".into()
                } else {
                    String::new()
                },
                kind: if i == 1 { Kind::Scroll } else { Kind::Potion },
                rule: Rule::default(),
                level: 0,
            });
            c.prop = Some(Prop::fixture(10 + i as Handle, i as u64 + 1));
        }
        (Reports::default(), live, belt)
    }

    #[test]
    fn different_publication_orders_reach_the_same_complete_snapshot() {
        let mut complete = Vec::new();
        for first in [1, 3, 11] {
            let (mut reports, mut live, mut belt) = setup();
            belt.resources = first;
            belt.placed = first;
            let initial = reports.change(&mut belt, &live, 2, 1).unwrap();
            assert!(initial.contains(&format!("props={}", first.count_ones())));
            assert!(initial.contains("selected=1111"));
            live.frame += 1;
            belt.resources = 15;
            belt.placed = 15;
            let pending = reports.change(&mut belt, &live, 2, 1).unwrap();
            assert!(pending.contains("props=4 requested_fx=0100 playing=0000"));
            belt.playing = 2;
            let observed = reports.change(&mut belt, &live, 2, 1).unwrap();
            assert!(observed.contains("playing=0100"));
            complete.push(observed);
            for _ in 0..360 {
                live.frame += 1;
                assert!(reports.change(&mut belt, &live, 2, 1).is_none());
            }
            belt.lanes[0].prop = Some(Prop::fixture(10, 5));
            assert!(
                reports
                    .change(&mut belt, &live, 2, 1)
                    .unwrap()
                    .contains("serials=[5, 2, 3, 4]")
            );
            belt.lanes[0].item.as_mut().unwrap().source = 9;
            assert!(
                reports
                    .change(&mut belt, &live, 2, 1)
                    .unwrap()
                    .contains("sources=[9, 1, 1, 1]")
            );
            belt.lanes[0].prop = Some(Prop::fixture(20, 6));
            assert!(reports.change(&mut belt, &live, 2, 1).is_some());
            belt.lanes[0].item.as_mut().unwrap().root =
                "d47006e9-8a51-453d-b200-9e0d42e9bbab".into();
            assert!(
                reports
                    .change(&mut belt, &live, 2, 1)
                    .unwrap()
                    .contains("d47006e9")
            );
            belt.lanes = Default::default();
            belt.placed = 0;
            belt.playing = 0;
            assert!(
                reports
                    .change(&mut belt, &live, 2, 1)
                    .unwrap()
                    .contains("selected=0000")
            );
            assert!(reports.change(&mut belt, &live, 2, 1).is_none());
        }
        assert!(complete.windows(2).all(|pair| pair[0] == pair[1]));
    }

    #[test]
    fn reporting_is_bounded_even_when_children_keep_changing() {
        let (mut reports, live, mut belt) = setup();
        let mut bytes = 0;
        for i in 1..=1000 {
            belt.lanes[0].prop = Some(Prop::fixture(i, i));
            if let Some(line) = reports.change(&mut belt, &live, 1, 1) {
                bytes += line.len() + PREFIX;
            }
        }
        assert!(bytes <= LIMIT);
        assert_eq!(reports.bytes, LIMIT);
    }
}
