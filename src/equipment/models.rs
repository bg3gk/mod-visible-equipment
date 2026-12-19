//! A binding only owns its two private sockets. Native indices are restored
//! before solving a new loadout and only while both visual identities match.
use super::{
    back,
    fit::{Body, Budget},
    motion::{Spring, Swing},
    profiles::DB,
};
use crate::{
    engine::{
        Bounds, Pose, Transform, World,
        actor::Wearer,
        weapons::{Loadout, Mount, Preview},
    },
    geometry::{Geometry, Mesh},
    occlusion::Scene,
    runtime::Live,
    ui,
    visibility::View,
};
use glam::{Quat, Vec3};
use std::hash::{DefaultHasher, Hash, Hasher};
#[cfg(feature = "fx-trace")]
mod paired;

#[derive(Default)]
pub(super) struct Bindings {
    items: Vec<Binding>,
    frame: Option<back::Frame>,
}

/// Socket installation and publication are separate decisions. Keep the
/// trace local until the caller has rechecked the loadout and contributors.
pub(super) struct FitTrace {
    #[cfg(feature = "fx-trace")]
    layout: u64,
    #[cfg(feature = "fx-trace")]
    rows: Vec<String>,
    #[cfg(feature = "fx-trace")]
    pub(super) paired: Option<paired::Check>,
}

impl FitTrace {
    pub(super) fn finish(self, _published: bool) {
        #[cfg(feature = "fx-trace")]
        self.report(_published, crate::log);
    }

    #[cfg(feature = "fx-trace")]
    fn next_layout() -> u64 {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1);
        NEXT.fetch_add(1, Ordering::Relaxed)
    }

    #[cfg(feature = "fx-trace")]
    fn report(self, published: bool, mut log: impl FnMut(String)) {
        let layout = self.layout;
        let total = self.rows.len();
        for (index, row) in self.rows.into_iter().enumerate() {
            log(format!(
                "VE fit layout={layout} index={index} total={total} published={published} {row}"
            ));
        }
        if let Some(check) = self.paired {
            log(check.skipped(if published { "busy" } else { "revoked" }));
        }
    }
}
#[cfg(feature = "fx-trace")]
fn trace_identity(pair: &Mount, slot: usize) -> Option<String> {
    let t = pair.target().tokens(slot)?;
    Some(format!(
        "world={} entity={} item={} display={} skeleton={} generation={}",
        t.world, t.entity, t.item, t.model, t.skeleton, t.generation
    ))
}

#[derive(Default)]
struct Binding {
    pair: Mount,
    bone: i32,
    shield: bool,
    mask: bool,
    mount: Pose,
    plane: Option<Pose>,
    scale: f32,
    spring: Spring,
    motion: Swing,
    hip: Option<Hip>,
    #[cfg(feature = "fx-trace")]
    adjustment: Option<String>,
    #[cfg(feature = "fx-trace")]
    pending_socket: Option<(u64, usize)>,
}
#[derive(Clone, Copy)]
struct Hip {
    // Cache the solution before service corrections. Reapplying a previous
    // corrected mount would accumulate a translation on every retry.
    confirmed: Option<Pose>,
    pending: bool,
    revision: u64,
    neighbours: u64,
    generation: Option<u64>,
}
impl Hip {
    fn previous(
        self,
        same_outfit: bool,
        revision: u64,
        neighbours: u64,
        generation: Option<u64>,
    ) -> Option<Pose> {
        if same_outfit
            && self.revision == revision
            && self.neighbours == neighbours
            && (generation.is_none() || self.generation == generation)
        {
            self.confirmed
        } else {
            None
        }
    }
}
impl Binding {
    fn modify(&mut self, owner: &str, slot: usize) {
        #[cfg(feature = "fx-trace")]
        let before = (self.mount, self.scale);
        let _receipt =
            self.pair
                .target()
                .modify(owner, slot, self.bone, &mut self.mount, &mut self.scale);
        // Back poses are later projected into the shared clothing frame.
        // Record both sides of the service call in the same bone space.
        #[cfg(feature = "fx-trace")]
        if matches!(slot, 1..=3) {
            self.adjustment = Some(format!(
                "input_xyz={:?} input_q={:?} input_size={} output_xyz={:?} output_q={:?} output_size={} {}",
                before.0.position.to_array(),
                before.0.rotation.to_array(),
                before.1,
                self.mount.position.to_array(),
                self.mount.rotation.to_array(),
                self.scale,
                _receipt
                    .details
                    .as_deref()
                    .unwrap_or("exchange=unavailable")
            ));
        }
    }
    fn step(
        &mut self,
        frame: Option<Pose>,
        parent: Option<Pose>,
        scale: f32,
        dt: f32,
        motion: bool,
    ) -> Pose {
        if let Some(local) = self.plane {
            if let (Some(frame), Some(parent)) = (frame, parent) {
                let pose = self.spring.step(local, dt, motion);
                return back::into_bone(frame, parent, pose, scale);
            }
            return self.mount;
        }
        self.spring.step(self.mount, dt, motion)
    }
    fn install(&mut self, gear: Loadout<'_>, body: &Body, i: usize, frame: Option<Pose>) -> bool {
        let motion = gear.motion();
        let parent = if self.plane.is_some() {
            body.pose(self.bone)
        } else {
            None
        };
        let mount = self.step(frame, parent, body.scale, 0., motion);
        #[cfg(feature = "fx-trace")]
        if let Some(trace) = &mut self.adjustment {
            use std::fmt::Write;
            let _ = write!(
                trace,
                " rest_xyz={:?} socket_xyz={:?} socket_q={:?}",
                self.mount.position.to_array(),
                mount.position.to_array(),
                mount.rotation.to_array()
            );
        }
        let label = (self.bone != self.pair.bone())
            .then(|| body.label(self.bone))
            .flatten();
        self.pair.install(
            gear,
            i,
            self.bone,
            label,
            Transform {
                position: mount.position,
                q: mount.rotation,
                scale: Vec3::splat(if self.mask { 0.0001 } else { self.scale }),
            },
            self.mask,
        )
    }
}

#[derive(Default)]
struct Piece {
    resource: String,
    slot: usize,
    family: String,
    key: String,
    rig: String,
    source: Pose,
    bounds: Bounds,
    mesh: Option<Mesh>,
    generation: Option<u64>,
    b: Binding,
}
use ve_fit::back::{Carrier, Occupancy, Socket as FitSocket, direction};
impl Piece {
    fn layer(&self) -> usize {
        if self.b.shield {
            2
        } else {
            usize::from(self.slot >= 2)
        }
    }
    fn on_back(&self) -> bool {
        !self.b.mask && direction(&self.key) != 0. && !self.hand()
    }
    fn footprint(&self, pose: Pose) -> back::Footprint {
        back::Footprint::new(
            pose,
            self.source,
            self.bounds,
            self.b.scale,
            self.layer(),
            self.mesh.as_deref().map(Vec::as_slice),
        )
    }
    fn hand(&self) -> bool {
        self.slot >= 2
            && direction(&self.key) != 0.
            && (self.family == "HandCrossbow" || self.rig == "ff3effc7-317e-0648-e413-b3a94f7f7faa")
    }
    fn light(&self) -> bool {
        self.slot >= 2
            && (self.family == "LightCrossbow"
                || self.rig == "9b2b0e6f-e461-34d6-8db0-2fbc6555c987")
    }
    fn large(&self) -> bool {
        self.light()
            || (self.slot >= 2
                && (self.family == "HeavyCrossbow"
                    || self.rig == "b2484a13-9733-aa39-87a1-a82c5f2e1d79"))
    }
    fn observe(&self, body: &Body, o: &mut Occupancy) {
        if self.b.mask {
            return;
        }
        if self.b.shield {
            o.shield = true;
            return;
        }
        if direction(&self.key) == 0. || self.hand() {
            return;
        }
        if self.slot < 2 {
            o.melee = true;
            o.staff |= self.family == "Quarterstaff";
            let d = self.bounds.extent();
            if d.z > 0.4
                && d.z > 1.65 * d.x
                && matches!(self.key.as_str(), "Upper_L" | "Upper_R")
                && let Some(p) = DB
                    .plane(&body.rig, &self.key)
                    .filter(|p| p.index() == self.b.pair.bone())
            {
                o.blades.push((self.key.clone(), p.scalar(3)))
            }
            o.blade |= matches!(
                self.family.as_str(),
                "Greatsword"
                    | "Longsword"
                    | "Shortsword"
                    | "Scimitar"
                    | "Rapier"
                    | "Dagger"
                    | "Sickle"
            );
        } else {
            o.ranged = true
        }
    }
    fn mount(&self, body: &Body, present: &Occupancy) -> (i32, Pose) {
        let native = self.b.pair.bone();
        FitSocket {
            slot: self.slot,
            key: &self.key,
            native,
            offset: self.b.pair.offset(),
            extent: self.bounds.extent(),
            resource: &self.resource,
            large: self.large(),
            light: self.light(),
            hand: self.hand(),
            shield: self.b.shield,
            rig: &body.rig,
            race: &body.race,
            width: body.width,
            hip_guard: body.hip_guard,
            padded: body.padded,
            civilian: body.civilian,
            parent: body.pose(native),
            normal: body.normal(),
        }
        .mount(
            &Carrier {
                scale: body.scale,
                joint: &|key| body.bone(key),
                surface: None,
            },
            present,
        )
    }
    fn avoid(&mut self, gear: Loadout<'_>, body: &Body, budget: &Budget) {
        if body.bare() {
            return;
        }
        let b = &mut self.b;
        let Some(bone) = body.pose(b.bone).or_else(|| gear.wearer()?.bone(b.bone)) else {
            return;
        };
        ve_fit::back::Contact {
            index: b.bone,
            scale: b.scale,
            normal: body.normal(),
            source: self.source,
            bounds: self.bounds,
            mesh: self.mesh.as_ref().map(|m| m.as_slice()),
        }
        .avoid(
            &Carrier {
                scale: body.scale,
                joint: &|key| body.bone(key),
                surface: None,
            },
            bone,
            &mut b.mount,
            || budget.available(),
            |probes, normal| body.clearance(probes, normal, budget),
        );
    }
}

/// A back-mounted weapon shares a frame with every layer placed above it.
fn prepare_layers(
    pieces: &mut [Piece],
    body: &Body,
    frame: Pose,
    mut correct: impl FnMut(&mut Piece),
) {
    let mut layers = Vec::new();
    for layer in 0..3 {
        for piece in pieces
            .iter_mut()
            .filter(|piece| piece.layer() == layer && piece.on_back())
        {
            let Some(parent) = body.pose(piece.b.bone) else {
                continue;
            };
            let mut pose = back::into_plane(frame, parent, piece.b.mount, body.scale);
            back::parallel(
                &mut pose,
                piece.source,
                piece.bounds,
                piece.b.shield,
                piece.large(),
            );
            let shape = piece.footprint(pose);
            pose.position.z = shape.placement(&layers);
            piece.b.mount = back::into_bone(frame, parent, pose, body.scale);
            let original = (piece.b.mount, piece.b.scale);
            correct(piece);
            let adjusted = back::into_plane(frame, parent, piece.b.mount, body.scale);
            piece.b.plane = Some(adjusted);
            // Outer layers see the accepted pose and dimensions. The final
            // shield goes directly into the hip solver's obstacle set.
            if layer < 2 {
                if original == (piece.b.mount, piece.b.scale) {
                    layers.push((shape, pose.position.z));
                } else {
                    layers.push((piece.footprint(adjusted), adjusted.position.z));
                }
            }
        }
    }
}

/// Build the collision set from the actual corrected sheath mounts. The solver
/// may retain a hip fit only while the local obstacle transforms still match.
fn prepare_neighbours(
    pieces: &mut [Piece],
    body: &Body,
    mut fit_joint: impl FnMut(&mut Piece),
) -> (usize, Vec<ve_fit::hip::Obstacle>, DefaultHasher) {
    let hands = pieces.iter().filter(|p| !p.b.mask && p.hand()).count();
    let mut nearby = Vec::new();
    let mut identities = DefaultHasher::new();
    for piece in pieces.iter_mut().filter(|p| !p.hand() && !p.b.mask) {
        if piece.b.plane.is_none() {
            fit_joint(piece);
        }
        let b = &piece.b;
        if hands != 0
            && let Some(parent) = body.pose(b.bone)
        {
            b.obstacle_key(
                piece.generation,
                piece.source,
                piece.bounds,
                &mut identities,
            );
            nearby.push(
                ve_fit::hip::Obstacle::from_mount(
                    parent,
                    b.mount,
                    piece.source,
                    piece.bounds,
                    b.scale,
                    body.scale,
                )
                .with_mesh(piece.mesh.clone(), b.shield),
            );
        }
    }
    (hands, nearby, identities)
}

impl Binding {
    fn obstacle_key(
        &self,
        generation: Option<u64>,
        source: Pose,
        bounds: Bounds,
        identities: &mut DefaultHasher,
    ) {
        (
            self.pair.identity(),
            self.bone,
            self.shield,
            generation,
            source.position.to_array().map(f32::to_bits),
            source.rotation.to_array().map(f32::to_bits),
            bounds.lo.to_array().map(f32::to_bits),
            bounds.hi.to_array().map(f32::to_bits),
            self.mount.position.to_array().map(f32::to_bits),
            self.mount.rotation.to_array().map(f32::to_bits),
            self.scale.to_bits(),
        )
            .hash(identities);
    }
}

impl Bindings {
    pub(super) fn has_weapon(&self) -> bool {
        self.items.iter().any(|binding| !binding.mask)
    }
    pub(super) fn needs_refinement(&self) -> bool {
        self.items
            .iter()
            .any(|b| b.hip.is_some_and(|fit| fit.pending))
    }
    pub(super) fn plane(&self, part: Preview<'_>) -> Option<back::Frame> {
        self.items
            .iter()
            .any(|b| b.plane.is_some() && b.pair.matches(part))
            .then_some(self.frame)
            .flatten()
    }
    pub fn restore(&mut self, w: World, live: &Live) {
        self.frame = None;
        for mut b in self.items.drain(..) {
            b.pair.restore(w, live);
        }
    }
    pub fn layout(
        &mut self,
        context: super::FitContext<'_>,
        ui: &ui::State,
        body: &Body,
        geometry: &Geometry,
        same_outfit: bool,
    ) -> FitTrace {
        #[cfg(feature = "fx-trace")]
        let layout = FitTrace::next_layout();
        #[cfg(feature = "fx-trace")]
        let mut rows = Vec::new();
        let gear = context.gear;
        let s = context.subject;
        let budget = context.budget;
        let mut prior = std::mem::take(&mut self.items);
        self.frame = None;
        // A replacement socket cannot inherit a predecessor's movement,
        // contact or placement generation, even when the handles match.
        prior.retain_mut(|b| b.pair.release(gear));
        let mut pieces = Vec::new();
        let mut present = Occupancy::default();
        gear.visit(
            ui,
            geometry,
            s.scene.view == View::Inventory,
            |mut candidate| {
                if let Some(old) = prior
                    .iter()
                    .find(|old| old.pair.identity() == candidate.mount.identity())
                {
                    candidate.mount.inherit(&old.pair)
                }
                let b = Binding {
                    bone: candidate.mount.bone(),
                    shield: candidate.key == "Shield",
                    pair: candidate.mount,
                    mask: candidate.mask,
                    scale: 1.,
                    ..Default::default()
                };
                let piece = Piece {
                    slot: candidate.slot,
                    resource: candidate.resource,
                    family: candidate.family,
                    rig: candidate.rig,
                    key: candidate.key,
                    source: candidate.source,
                    bounds: candidate.bounds,
                    mesh: candidate.mesh,
                    generation: candidate.generation,
                    b,
                };
                piece.observe(body, &mut present);
                pieces.push(piece)
            },
        );
        let frame = if pieces.iter().any(Piece::on_back) {
            back::Frame::fit(body, budget).map(|(tracking, initial)| {
                self.frame = Some(tracking);
                initial
            })
        } else {
            None
        };
        for piece in pieces.iter_mut().filter(|piece| !piece.b.mask) {
            (piece.b.bone, piece.b.mount) = piece.mount(body, &present);
        }
        #[cfg(feature = "fx-trace")]
        let mut shield = None;
        if let Some(frame) = frame {
            prepare_layers(&mut pieces, body, frame, |piece| {
                #[cfg(feature = "fx-trace")]
                let original = (piece.b.mount, piece.b.scale);
                piece.b.modify(&s.uuid, piece.slot);
                #[cfg(feature = "fx-trace")]
                if piece.b.shield
                    && piece.slot == 1
                    && original.0.position != piece.b.mount.position
                {
                    shield = Some(original);
                }
            });
        }
        use ve_fit::hip::Obstacle;
        let (mut hands, mut nearby, mut identities) =
            prepare_neighbours(&mut pieces, body, |piece| {
                piece.b.modify(&s.uuid, piece.slot);
                piece.avoid(gear, body, budget);
            });
        #[cfg(feature = "fx-trace")]
        let mut paired = shield
            .filter(|_| s.scene.view == View::World)
            .map(|original| paired::Check::new(layout, &pieces, body, original, same_outfit));
        for (index, mut piece) in pieces.into_iter().enumerate() {
            let hand = !piece.b.mask && piece.hand();
            #[cfg(feature = "fx-trace")]
            let mut hip = None;
            if !piece.b.mask {
                let b = &mut piece.b;
                let old = prior.iter().find(|p| {
                    !p.mask
                        && p.pair.identity() == b.pair.identity()
                        && p.bone == b.bone
                        && p.plane.is_some() == b.plane.is_some()
                });
                if let Some(old) = old {
                    b.spring = old.spring;
                    b.motion = old.motion;
                }
                if hand && let Some(parent) = body.pose(b.bone) {
                    let revision = gear.contributors;
                    let mesh = piece.mesh;
                    let shape = ve_fit::back::Contact {
                        index: b.bone,
                        scale: b.scale,
                        normal: body.normal(),
                        source: piece.source,
                        bounds: piece.bounds,
                        mesh: mesh.as_deref().map(Vec::as_slice),
                    };
                    let result = shape.hip(
                        &Carrier {
                            scale: body.scale,
                            joint: &|key| body.bone(key),
                            surface: Some(&|p, n, lo, hi| body.hip_surface(p, n, lo, hi)),
                        },
                        parent,
                        b.mount,
                        piece.slot == 3,
                        &nearby,
                        || budget.available(),
                    );
                    let neighbours = identities.finish();
                    let valid = result.filter(|fit| fit.overlap <= 0.006 * body.scale);
                    let previous = old
                        .and_then(|prev| prev.hip)
                        .and_then(|h| {
                            h.previous(same_outfit, revision, neighbours, piece.generation)
                        })
                        .filter(|&pose| {
                            valid.is_some()
                                || nearby.is_empty()
                                || result.is_none() && (mesh.is_none() || !budget.available())
                                || shape.clears(parent, pose, body.scale, &nearby, || {
                                    budget.available()
                                })
                        });
                    let confirmed = valid.map(|fit| fit.pose).or(previous);
                    b.mount = confirmed
                        .or_else(|| result.map(|fit| fit.pose))
                        .unwrap_or(b.mount);
                    b.hip = Some(Hip {
                        confirmed,
                        pending: valid.is_none(),
                        revision,
                        generation: piece
                            .generation
                            .or_else(|| old.and_then(|b| b.hip)?.generation),
                        neighbours,
                    });
                    #[cfg(feature = "fx-trace")]
                    let baseline = b.mount;
                    b.modify(&s.uuid, piece.slot);
                    #[cfg(feature = "fx-trace")]
                    if let Some(check) = &mut paired {
                        check.record(
                            piece.slot,
                            result,
                            budget.available(),
                            baseline == b.mount && shape.scale == b.scale,
                        );
                    }
                    hands -= 1;
                    if hands > 0 {
                        b.obstacle_key(
                            piece.generation,
                            piece.source,
                            piece.bounds,
                            &mut identities,
                        );
                        nearby.push(
                            Obstacle::from_mount(
                                parent,
                                b.mount,
                                piece.source,
                                piece.bounds,
                                b.scale,
                                body.scale,
                            )
                            .with_mesh(mesh.clone(), false),
                        );
                    }
                    #[cfg(feature = "fx-trace")]
                    let reason = if result.is_some_and(|f| f.overlap > 0.006 * body.scale) {
                        "neighbour"
                    } else if result.is_some() {
                        "surface"
                    } else if mesh.is_none() {
                        "waiting-for-mesh"
                    } else if !budget.available() {
                        "deadline"
                    } else {
                        "insufficient-surface"
                    };
                    #[cfg(feature = "fx-trace")]
                    {
                        hip = Some(format!(
                            "baseline={:?} facing={:?} selection={} reason={reason} result={result:?}",
                            baseline.position.to_array(),
                            baseline.rotation.to_array(),
                            if valid.is_some() {
                                "contact"
                            } else if previous.is_some() {
                                "previous"
                            } else if result.is_some() {
                                "crowded"
                            } else {
                                "estimate"
                            }
                        ));
                    }
                } else if hand {
                    b.modify(&s.uuid, piece.slot);
                }
            }
            let installed = piece.b.install(gear, body, index, frame);
            #[cfg(feature = "fx-trace")]
            if !installed && let Some(check) = &mut paired {
                check.fail("invalid-layout");
            }
            #[cfg(feature = "fx-trace")]
            if !piece.b.mask {
                let sample = piece.b.plane.unwrap_or(piece.b.mount);
                // A frame-space input lets the offline test separate attachment
                // errors from differences in idle phases and animated clothing.
                let anchor = frame
                    .zip(body.pose(piece.b.bone))
                    .map(|(f, p)| back::into_plane(f, p, Pose::default(), body.scale))
                    .unwrap_or_default();
                let identity = trace_identity(&piece.b.pair, piece.slot).unwrap_or_default();
                if installed && piece.b.adjustment.is_some() {
                    piece.b.pending_socket = Some((layout, piece.slot));
                }
                let role = if piece.b.shield {
                    "shield"
                } else if hand {
                    "hand"
                } else {
                    "other"
                };
                rows.push(format!(
                    "installed={installed} owner={} view={:?} revision={} {identity} role={role} mesh={} rig={} model={} slot={} sheath={} bone={} frame={} position={:?} rotation={:?} source={:?} scale={} anchor={:?} orientation={:?} native={:?} {} {}",
                    s.uuid,
                    s.scene.view,
                    gear.contributors,
                    piece.generation.unwrap_or(0),
                    body.rig,
                    piece.resource,
                    piece.slot,
                    piece.key,
                    piece.b.bone,
                    if piece.b.plane.is_some() {
                        "back"
                    } else {
                        "joint"
                    },
                    sample.position.to_array(),
                    sample.rotation.to_array(),
                    piece.source.position.to_array(),
                    piece.b.scale,
                    anchor.position.to_array(),
                    anchor.rotation.to_array(),
                    piece.b.pair.offset().to_array(),
                    piece.b.adjustment.take().unwrap_or_default(),
                    hip.as_deref().unwrap_or("selection=none")
                ));
            }
            if installed {
                self.items.push(piece.b)
            }
        }
        FitTrace {
            #[cfg(feature = "fx-trace")]
            paired: paired.map(|mut check| {
                check.neighbours(nearby);
                check
            }),
            #[cfg(feature = "fx-trace")]
            layout,
            #[cfg(feature = "fx-trace")]
            rows,
        }
    }
    pub fn animate(
        &mut self,
        gear: Loadout<'_>,
        current: Wearer<'_>,
        dt: f32,
        scene: &mut Scene,
    ) -> usize {
        let shield = self.items.iter().any(|b| b.shield && !b.mask);
        let crowded = self.items.len() > 2;
        // Reuse the callback's first lookup. No borrow from that lookup
        // may supply a second part after arbitration of the first one.
        let frame = self.frame.and_then(|f| f.pose(current.pose()));
        let mut source = Some(current);
        let mut count = 0;
        self.items.retain_mut(|b| {
            if b.mask {
                return true;
            }
            let Some(actor) = source.take().or_else(|| gear.wearer()) else {
                b.pair.release(gear);
                return false;
            };
            let parent = actor.bone(b.bone);
            let (scale, front) = (actor.scale(), actor.front());
            let mount = b.step(frame, parent, scale, dt, gear.motion());
            let goal = Transform {
                q: mount.rotation,
                position: mount.position,
                scale: Vec3::splat(b.scale),
            };
            let mut animated = false;
            #[cfg(feature = "fx-trace")]
            let mut readback = b.pending_socket.take().map(|id| (id, Transform::default()));
            source = b.pair.animate(
                &gear,
                goal,
                parent,
                shield.then_some(&mut *scene),
                #[cfg(feature = "fx-trace")]
                readback.as_mut().map(|(_, pose)| pose),
                |centre| {
                    let parent = parent?;
                    let pivot = parent.compose(Pose {
                        position: mount.position * scale,
                        rotation: mount.rotation,
                    });
                    let normal = frame
                        .filter(|_| b.plane.is_some())
                        .map(|f| f.rotation * Vec3::Z);
                    let lag = if gear.motion() {
                        let lag = b.motion.weapon(
                            pivot,
                            centre - pivot.position,
                            normal.unwrap_or(-front),
                            dt,
                            b.shield,
                            crowded,
                        );
                        normal.map_or(lag, |n| {
                            back::constrain(lag, pivot.rotation.conjugate() * n)
                        })
                    } else {
                        Quat::IDENTITY
                    };
                    animated = true;
                    Some(lag)
                },
            );
            #[cfg(feature = "fx-trace")]
            if source.is_some()
                && let Some(((layout, slot), observed)) = readback
                && let Some(identity) = trace_identity(&b.pair, slot)
            {
                crate::log(format!(
                    "VE socket layout={layout} frame={} revision={} {identity} slot={slot} bone={} observed_xyz={:?} observed_q={:?} observed_scale={:?}",
                    gear.frame(), gear.contributors, b.bone, observed.position.to_array(),
                    observed.q.to_array(), observed.scale.to_array()
                ));
            }
            if source.is_some() {
                count += usize::from(animated);
                true
            } else {
                b.pair.release(gear);
                false
            }
        });
        count
    }
}
#[cfg(all(test, feature = "fx-trace"))]
#[test]
fn trace_records_the_shield_and_both_ranged_sockets_in_bone_space() {
    for slot in 0..4 {
        let mut binding = Binding {
            mount: Pose {
                position: Vec3::Z * 0.125,
                ..Pose::default()
            },
            scale: 1.,
            ..Binding::default()
        };
        // An absent owner leaves the service input untouched.
        binding.modify("", slot);
        if slot == 0 {
            assert!(binding.adjustment.is_none());
        } else {
            let row = binding.adjustment.unwrap();
            assert!(row.contains("exchange=unavailable"));
            assert!(row.contains("input_xyz=[0.0, 0.0, 0.125]"));
            assert!(row.contains("output_xyz=[0.0, 0.0, 0.125]"));
        }
    }
}

#[cfg(all(test, feature = "fx-trace"))]
#[test]
fn socket_installation_does_not_authorize_a_revoked_layout() {
    let mut rows = Vec::new();
    for published in [false, true] {
        FitTrace {
            layout: FitTrace::next_layout(),
            paired: None,
            rows: vec![
                "installed=true item=18446744073709551615".into(),
                "installed=false item=2".into(),
            ],
        }
        .report(published, |row| rows.push(row));
    }
    let id = |row: &str| {
        row.strip_prefix("VE fit layout=")
            .unwrap()
            .split_once(' ')
            .unwrap()
            .0
            .parse::<u64>()
            .unwrap()
    };
    assert_eq!(id(&rows[0]), id(&rows[1]));
    assert!(id(&rows[2]) > id(&rows[1]));
    assert_eq!(id(&rows[2]), id(&rows[3]));
    assert!(
        rows[0]
            .ends_with("index=0 total=2 published=false installed=true item=18446744073709551615")
    );
    assert!(rows[3].ends_with("index=1 total=2 published=true installed=false item=2"));
}

#[cfg(test)]
#[path = "matrix.rs"]
mod matrix;
