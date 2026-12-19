//! Keep live rendering handles on their owning threads. Worker jobs only see
//! immutable transforms and owned byte arrays. A visual may recycle its address
//! when a character changes form, so also identify its ECS part and resource.
mod dx11;
pub(in crate::engine) use dx11::{dispatch as dx_dispatch, reset as dx_reset};
mod vulkan;
pub(super) use vulkan::{device_lost, draw_part};

use super::worker::Worker;
use crate::engine::{
    actor::{Identity, Part},
    *,
};
use glam::{Mat4, Vec3};
use std::collections::HashMap;
use std::sync::{Arc, OnceLock, Weak};
use std::time::{Duration, Instant};

const LIMIT: usize = 32 << 20;
// Account for the queue at party scale. A few large cloth models must
// not crowd out every small weapon on a simultaneous level load.
const JOBS: usize = 32;
const STAGING: usize = 64 << 20;
const MAX_FACES: usize = 250_000;

#[cfg(feature = "fx-trace")]
pub(in crate::engine) fn report_shutdown() {
    if build().vk.renderer != 0 {
        vulkan::report_shutdown();
    }
}

pub type Mesh = Arc<Vec<[Vec3; 3]>>;
struct Decoded {
    mesh: Mesh,
    // The clipper may also address coarser draws. Never merge these
    // duplicate surfaces into the mesh used for fitting or shield depth.
    draws: Mesh,
    // Keep the source bytes alongside a bounded small mesh. A cut through
    // one original face must interpolate its material channels as well.
    streams: Arc<Vec<Vec<u8>>>,
}
enum Readback {
    Mesh(Decoded),
    CompletedLate,
}

#[derive(Default)]
struct Delivery {
    result: OnceLock<Readback>,
    // One fresh capture after a confirmed late completion. Carry this
    // limit through queue admission and source availability changes.
    recovery: bool,
    #[cfg(feature = "fx-trace")]
    timing: Timing,
}
#[cfg(feature = "fx-trace")]
#[derive(Default)]
struct Timing {
    preparing: Option<Instant>,
    requested: OnceLock<Instant>,
    admission: OnceLock<Instant>,
    submitted: OnceLock<Instant>,
    transferred: OnceLock<Instant>,
    reported: OnceLock<()>,
}
#[cfg(feature = "fx-trace")]
impl Timing {
    // The renderer timestamps submission after issuing the copy, so this
    // interval includes the submission call but excludes staging preparation.
    fn queue_to_submit_us(&self) -> Option<u128> {
        Some(
            self.submitted
                .get()?
                .checked_duration_since(*self.admission.get()?)?
                .as_micros(),
        )
    }
    fn undelivered(&self, deadline: Instant) -> &'static str {
        if self.requested.get().is_some_and(|&at| at >= deadline) {
            "expired-before-staging"
        } else if self.admission.get().is_some_and(|&at| at >= deadline) {
            "expired-before-queue"
        } else {
            "undelivered"
        }
    }
}
#[cfg(feature = "fx-trace")]
fn remaining_us(deadline: Instant, stamp: Instant) -> i128 {
    deadline.saturating_duration_since(stamp).as_micros() as i128
        - stamp.saturating_duration_since(deadline).as_micros() as i128
}
impl Delivery {
    fn get(&self) -> Option<&Decoded> {
        match self.result.get()? {
            Readback::Mesh(mesh) => Some(mesh),
            Readback::CompletedLate => None,
        }
    }
    fn set(&self, mesh: Decoded) -> Result<(), Readback> {
        self.result.set(Readback::Mesh(mesh))
    }
    fn can_recover(&self) -> bool {
        !self.recovery && matches!(self.result.get(), Some(Readback::CompletedLate))
    }
    fn next_request(&self, refresh_cloth: bool) -> Self {
        Self {
            recovery: !refresh_cloth && (self.recovery || self.can_recover()),
            ..Self::default()
        }
    }
}
type Ticket = Arc<Delivery>;
#[derive(Default)]
struct Progress {
    revision: u64,
    late: u64,
}
#[derive(Default)]
pub struct Geometry {
    entries: HashMap<(usize, Handle), Entry>,
    draining: HashMap<(usize, Handle), Weak<Delivery>>,
    updates: HashMap<Identity, Progress>,
    revision: u64,
    frame: u64,
    serial: u64,
}
/// Actor bones and visual root sampled on the client at submission. A
/// completed ticket may be consumed many poses later, even in another view.
#[derive(Clone, Copy, Default)]
pub(crate) struct Anchors {
    pub waist: Option<Pose>,
    pub back: Option<Pose>,
    pub drivers: [Option<(i32, Pose)>; 3],
}
#[derive(Clone, Copy, Default)]
pub(crate) struct Capture {
    pub anchors: Anchors,
    pub root: Transform,
}
pub(crate) struct Sample {
    pub serial: u64,
    pub mesh: Mesh,
    pub capture: Capture,
    pub previous: Option<(Mesh, Capture)>,
}
/// A readback belongs to this concrete model in this actor's rig. The
/// private copy and publication serials identify recycled dummies. Never use a
/// retained address to recover the object for a later callback.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default)]
pub(crate) struct Recipient {
    actor: Identity,
    item: Handle,
    slot: Option<u8>,
    part: Part,
    allocation: (u64, u64),
}
impl Recipient {
    pub(in crate::engine) fn body(actor: Identity) -> Self {
        Self {
            actor,
            part: actor.root,
            ..Default::default()
        }
    }
    pub(in crate::engine) fn slot(actor: Identity, slot: u8, item: Handle, part: Part) -> Self {
        Self {
            actor,
            slot: Some(slot),
            item,
            part,
            allocation: (0, 0),
        }
    }
    pub(in crate::engine) fn dummy(
        actor: Identity,
        slot: u8,
        item: Handle,
        allocation: (u64, u64),
        part: Part,
    ) -> Self {
        Self {
            actor,
            slot: Some(slot),
            item,
            part,
            allocation,
        }
    }
    fn key(self) -> (usize, Handle) {
        (self.part.model, self.part.handle)
    }
    fn accepts(self, v: &Visual) -> bool {
        self.part == Part::new(self.part.handle, v)
    }
    pub fn generation(self, w: World, g: &Geometry) -> Option<u64> {
        let v = self.part.resolve(&w)?;
        Some(g.measured(v, self)?.0)
    }
    pub fn needs_request(self, g: &Geometry, deadline: Instant, verify: bool) -> bool {
        g.retry(self, deadline)
            || verify && g.entries.get(&self.key()).is_some_and(|e| e.recapture())
    }
    pub fn request(
        self,
        w: World,
        g: &mut Geometry,
        deadline: Instant,
        anchors: Anchors,
        refresh: bool,
    ) {
        if let Some(v) = self.part.resolve(&w) {
            g.request_on_rig(v, self, deadline, anchors, refresh)
        }
    }
}
struct Entry {
    recipient: Recipient,
    signature: u64,
    serial: u64,
    capture: Capture,
    dynamic: bool,
    retained: Option<(u64, Capture, Mesh)>,
    used: u64,
    deadline: Instant,
    ticket: Ticket,
    draws: Vec<DrawPart>,
    wait: Option<Wait>,
    notice: u64,
    observations: u8,
    refreshed: bool,
}
/// A refused admission is distinct from a submitted transfer. Reacquire
/// capacity before preparing any new native staging resources.
enum Wait {
    Sources,
    DirectX(usize),
    Vulkan(u64),
    Previous(Weak<Delivery>),
}
impl Wait {
    fn ready(&self) -> bool {
        match self {
            Self::Sources => false,
            Self::DirectX(bytes) => dx11::available(*bytes),
            Self::Vulkan(bytes) => vulkan::available(*bytes),
            Self::Previous(prior) => prior.strong_count() == 0,
        }
    }
}
#[derive(Clone, PartialEq, Eq)]
pub(in crate::engine) struct DrawPart {
    pub object_slot: usize,
    pub vertices: usize,
    pub attributes: Arc<[[u8; 6]]>,
    pub drawable: usize,
    pub model: usize,
    pub first: usize,
    pub stream: usize,
    pub stride: usize,
    pub width: usize,
    pub vertex: usize,
    pub position: usize,
    pub index: usize,
    pub count: usize,
}
#[derive(Clone, Copy)]
pub(in crate::engine) enum SkipMesh {
    Missing,
    Unsupported,
    Replaced,
    InFlight,
    Dropped,
    Expired,
}
pub(in crate::engine) struct Verified<'a> {
    pub mesh: Mesh,
    pub primary: Mesh,
    pub parts: &'a [DrawPart],
    pub streams: &'a Arc<Vec<Vec<u8>>>,
}
impl Entry {
    #[cfg(feature = "fx-trace")]
    fn trace_transfer(&self) {
        let t = &self.ticket.timing;
        if t.reported.get().is_some() || self.wait.is_some() || self.pending() {
            return;
        }
        let Some(&requested) = t.requested.get() else {
            return;
        };
        let state = match self.ticket.result.get() {
            Some(Readback::CompletedLate) => "late",
            Some(Readback::Mesh(_)) if self.ticket.recovery => "ready",
            Some(Readback::Mesh(_)) => return,
            None => t.undelivered(self.deadline),
        };
        if t.reported.set(()).is_err() {
            return;
        }
        // Emit once on the observing thread, never inside a graphics callback.
        let remaining =
            |stamp: &OnceLock<Instant>| stamp.get().map(|&s| remaining_us(self.deadline, s));
        crate::log(format!(
            "Geometry transfer actor={:x} part={:x} slot={:?} serial={} recovery={} state={state} request_left_us={} submit_left_us={:?} transfer_left_us={:?} prepare_us={:?} admission_left_us={:?} queue_to_submit_us={:?}",
            self.recipient.actor.root.handle,
            self.recipient.part.handle,
            self.recipient.slot,
            self.serial,
            self.ticket.recovery,
            remaining_us(self.deadline, requested),
            remaining(&t.submitted),
            remaining(&t.transferred),
            t.preparing
                .map(|start| requested.duration_since(start).as_micros()),
            remaining(&t.admission),
            t.queue_to_submit_us()
        ));
    }
    fn measured(&self) -> Option<(u64, Capture, &Mesh)> {
        if let Some(decoded) = self.ticket.get() {
            return Some((self.serial, self.capture, &decoded.mesh));
        }
        self.retained
            .as_ref()
            .map(|(serial, capture, mesh)| (*serial, *capture, mesh))
    }
    fn recapture(&self) -> bool {
        self.dynamic && !self.refreshed && self.notice != 0 && self.ticket.get().is_some()
    }
    fn pending(&self) -> bool {
        Arc::strong_count(&self.ticket) > 1 && self.ticket.get().is_none()
    }
    fn retry(&self, deadline: Instant) -> bool {
        Instant::now() < deadline
            && Arc::strong_count(&self.ticket) == 1
            && self.ticket.get().is_none()
            // An earlier part can take the last slot after notification.
            // Admission rechecks capacity and renews the wait if necessary.
            && match &self.wait {
                Some(wait) => self.notice != 0 || wait.ready(),
                None => self.notice != 0 && self.ticket.can_recover(),
            }
    }
    fn notify(&mut self, revision: &mut u64, sources_ready: impl FnOnce() -> bool) {
        if self.ticket.get().is_none() {
            let ready = match &self.wait {
                Some(Wait::Sources) => self.notice != 0 || sources_ready(),
                Some(wait) => wait.ready(),
                None => self.ticket.can_recover() && !self.pending(),
            };
            if !ready {
                self.notice = 0;
                return;
            }
        }
        if self.notice == 0 {
            *revision += 1;
            self.notice = *revision;
        }
    }
}

fn draw_request(previous: Option<&Entry>, reason: SkipMesh, now: Instant) -> Option<(Instant, u8)> {
    let deadline = now + Duration::from_millis(300);
    let round = match (previous, reason) {
        (None, SkipMesh::Missing) | (Some(_), SkipMesh::Replaced) => 0,
        (Some(e), SkipMesh::Expired | SkipMesh::Dropped)
            if e.observations < 5 && e.retry(deadline) =>
        {
            e.observations
        }
        _ => return None,
    };
    Some((deadline, round + 1))
}
#[derive(Clone, Copy)]
struct Layout {
    local: Mat4,
    vertices: usize,
    stride: usize,
    indices: usize,
    width: usize,
    split: bool,
    lod: u8,
}
struct Source {
    object_slot: usize,
    attributes: Option<Arc<[[u8; 6]]>>,
    layout: Layout,
    v: usize,
    i: usize,
    uv: usize,
    stream: usize,
    drawable: usize,
    model: usize,
}
impl Source {
    fn cloth(&self) -> bool {
        self.attributes.is_none()
    }
    fn buffers(&self) -> impl Iterator<Item = (usize, usize, u32)> {
        let l = self.layout;
        [
            (
                self.v,
                l.vertices * l.stride,
                if self.cloth() { 0 } else { 1 },
            ),
            (self.i, l.indices * l.width, 2),
        ]
        .into_iter()
        .chain(l.split.then_some((self.uv, l.vertices * 4, 1)))
    }
}
static SURFACES: Worker<Batch> = Worker::new("VE surfaces", 12, Batch::process);

pub(super) fn close() -> Option<std::thread::JoinHandle<()>> {
    SURFACES.close()
}

struct Batch {
    layouts: Vec<Layout>,
    bytes: Vec<Vec<u8>>,
    ticket: Ticket,
    deadline: Instant,
}
impl Batch {
    fn new(parts: &[Source], ticket: Ticket, deadline: Instant) -> Self {
        Self {
            layouts: parts.iter().map(|p| p.layout).collect(),
            bytes: Vec::new(),
            ticket,
            deadline,
        }
    }
    // Source inspection and native staging can each consume the remaining
    // window. Neither expiry signals a transfer or grants a fresh capture.
    fn request(self, now: Instant, stage: impl FnOnce(Self)) {
        #[cfg(feature = "fx-trace")]
        let _ = self.ticket.timing.requested.set(now);
        if now < self.deadline {
            stage(self);
        }
    }
    fn admit(&self, now: Instant) -> bool {
        if Arc::strong_count(&self.ticket) == 1 {
            return false;
        }
        #[cfg(feature = "fx-trace")]
        let _ = self.ticket.timing.admission.set(now);
        now < self.deadline
    }
    fn finish(self) {
        SURFACES.submit(self);
    }
    #[cfg(feature = "fx-trace")]
    fn submitted(&self) {
        let _ = self.ticket.timing.submitted.set(Instant::now());
    }

    // Call only after every DX11 map succeeded or a Vulkan fence signalled.
    // A timeout alone, a lost owner and a failed transfer publish nothing.
    // Late bytes never reach the solver, including a copy of a cloth stream.
    fn after_transfer(&self, now: Instant) -> bool {
        #[cfg(feature = "fx-trace")]
        let _ = self.ticket.timing.transferred.set(now);
        if Arc::strong_count(&self.ticket) == 1 || SURFACES.closed() {
            return false;
        }
        if now >= self.deadline {
            let _ = self.ticket.result.set(Readback::CompletedLate);
            return false;
        }
        true
    }

    fn process(mut self) {
        if !self.after_transfer(Instant::now()) {
            return;
        }
        let Some(decoded) = self.decode() else {
            return;
        };
        let streams = if decoded.len() <= 32768
            && self.bytes.iter().map(Vec::len).sum::<usize>() <= 2 << 20
        {
            std::mem::take(&mut self.bytes)
        } else {
            Vec::new()
        };
        let n = self
            .layouts
            .iter()
            .take_while(|l| l.lod == 0)
            .map(|l| l.indices / 3)
            .sum::<usize>();
        let draws = Arc::new(decoded);
        let mesh = if n == draws.len() {
            draws.clone()
        } else {
            Arc::new(draws[..n].to_vec())
        };
        if self.after_transfer(Instant::now()) {
            let _ = self.ticket.set(Decoded {
                mesh,
                draws,
                streams: Arc::new(streams),
            });
        }
    }
    fn decode(&self) -> Option<Vec<[Vec3; 3]>> {
        let mut mesh = Vec::with_capacity(self.layouts.iter().map(|l| l.indices / 3).sum());
        let mut raw = self.bytes.iter();
        for part in &self.layouts {
            let streams = [raw.next()?, raw.next()?];
            if part.split && raw.next()?.len() != part.vertices * 4 {
                return None;
            }
            if streams[0].len() != part.vertices * part.stride
                || streams[1].len() != part.indices * part.width
            {
                return None;
            }
            let mut points = Vec::with_capacity(part.vertices);
            for v in streams[0].chunks_exact(part.stride) {
                let p = part
                    .local
                    .transform_point3(unsafe { v.as_ptr().cast::<Vec3>().read_unaligned() });
                if !p.is_finite() {
                    return None;
                }
                points.push(p)
            }
            for tri in streams[1].chunks_exact(part.width * 3) {
                let point = |i: usize| -> Option<Vec3> {
                    let source = &tri[i * part.width..];
                    let id = if part.width == 2 {
                        u16::from_le_bytes(source[..2].try_into().ok()?) as usize
                    } else {
                        u32::from_le_bytes(source[..4].try_into().ok()?) as usize
                    };
                    points.get(id).copied()
                };
                mesh.push([point(0)?, point(1)?, point(2)?])
            }
        }
        (!mesh.is_empty() && raw.next().is_none()).then_some(mesh)
    }
}
fn matrix(t: Transform) -> Mat4 {
    Mat4::from_scale_rotation_translation(t.scale, t.q, t.position)
}
// The caller holds a current renderer model with a checked 0x68 span.
// Never follow an address retained by a previous frame.
unsafe fn buffers(model: usize) -> [usize; 2] {
    [0x50, 0x58].map(|offset| unsafe {
        field::<usize>(((model + offset) as *const usize).read_unaligned(), 0)
    })
}
impl DrawPart {
    pub(in crate::engine) fn matches(&self, object: usize, model: usize) -> bool {
        object == self.drawable
            && model == self.model
            && unsafe {
                field::<usize>(object, 0x80) == model
                    && read(model, 0x68)
                    && self.current(model, buffers(model))
            }
    }

    // A wrapper, buffer or attribute array can be reused in place. Check
    // the native split stream stride (UV0) separately from packed positions.
    unsafe fn current(&self, model: usize, pair: [usize; 2]) -> bool {
        unsafe {
            let layout = ((model + 0x30) as *const [u32; 4]).read_unaligned();
            if *((model + 0x60) as *const u8) != 1
                || pair != [self.vertex, self.index]
                || layout.map(|v| v as usize)
                    != [
                        self.count,
                        self.width,
                        self.vertices,
                        if self.position == 0 { self.stride } else { 4 },
                    ]
                || (self.position != 0
                    && field::<usize>(field::<usize>(field::<usize>(model, 0x88), 0), 0)
                        != self.position)
            {
                return false;
            }
            let a = ((model + 0x40) as *const Array<[u8; 6]>).read_unaligned();
            a.valid(256)
                && a.count as usize == self.attributes.len()
                && read(a.data as usize, 6 * a.count as usize)
                && a.view() == &*self.attributes
        }
    }
}
fn inspect(v: &Visual, draws: &[DrawPart]) -> Option<(u64, bool)> {
    let mut confirmed = 0;
    let objects = v.objects.data as usize;
    if v.resource == 0
        || v.objects.count == 0
        || !v.objects.valid(512)
        || !read(objects, 16 * v.objects.count as usize)
    {
        return None;
    }
    let mut tag = v.scene as u64;
    for i in 0..v.objects.count as usize {
        unsafe {
            let obj = objects + 16 * i;
            // The entire object array was checked above. Only the renderer
            // object and its model need additional span checks.
            let lod = *((obj + 8) as *const u8);
            if lod > 3 {
                continue;
            }
            tag = (tag ^ u64::from(lod)).wrapping_mul(1099511628211);
            let r = (obj as *const usize).read_unaligned();
            tag = (tag ^ r as u64).wrapping_mul(1099511628211);
            let model = field::<usize>(r, 0x80);
            tag = (tag ^ model as u64).wrapping_mul(1099511628211);
            if read(model, 0x68) {
                // Read only the addresses from this callback. A saved draw may
                // have been released before this walk.
                let pair = buffers(model);
                if let Some(part) = draws.iter().find(|p| p.object_slot == i)
                    && part.drawable == r
                    && part.model == model
                    && part.current(model, pair)
                {
                    confirmed += 1;
                }
                // A transfer may start with an empty wrapper. Observe its
                // publication without hashing rotating cloth handles.
                for handle in pair {
                    tag = (tag ^ u64::from(handle != 0)).wrapping_mul(1099511628211);
                }
                for offset in [0x30, 0x38, 0x40, 0x48, 0x58] {
                    let value = ((model + offset) as *const u64).read_unaligned();
                    tag = (tag ^ value).wrapping_mul(1099511628211);
                }
                tag = (tag ^ u64::from(*((model + 0x60) as *const u8))).wrapping_mul(1099511628211);
            }
        }
    }
    Some((tag, confirmed == draws.len()))
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Unavailable {
    Transform,
    NoBaseLod,
    Loading,
    Renderer,
    Format,
    MissingBuffer,
    SizeMismatch,
    NoSimulation,
    Limit,
}

// Keep the first cause on LOD 0 if no usable primary mesh arrives.
// Higher LODs alone cannot serve as the contact surface.
unsafe fn parts(v: &Visual) -> Result<Vec<Source>, Unavailable> {
    unsafe {
        let mut result = Vec::new();
        let mut reason = None;
        let (mut total, mut faces) = (0, 0);
        let inv = matrix(v.transform).inverse();
        if !inv.is_finite() {
            return Err(Unavailable::Transform);
        }
        let rig = v.rig();
        let sheathed = posed(rig)
            && (0..(*rig).count.min(128) as usize)
                .any(|i| (*(*rig).bones.add(i)).name.text() == "Dummy_Sheath");
        for i in 0..v.objects.count as usize {
            let obj = v.objects.data as usize + 16 * i;
            let lod = field::<u8>(obj, 8);
            if lod > 3 || (lod > 0 && !sheathed) {
                continue;
            }
            let r = field::<usize>(obj, 0);
            let source = match source(v, i, r, inv, sheathed) {
                Ok(source) => source,
                Err(issue) => {
                    if lod == 0 {
                        reason.get_or_insert(issue);
                    }
                    continue;
                }
            };
            let layout = source.layout;
            if layout.lod > 0 && source.cloth() {
                continue;
            }
            faces += layout.indices / 3;
            total += source.buffers().map(|s| s.1).sum::<usize>();
            if total > LIMIT || faces > MAX_FACES {
                return Err(Unavailable::Limit);
            }
            result.push(source);
        }
        result.sort_by_key(|s| s.layout.lod);
        if result.first().is_some_and(|p| p.layout.lod == 0) {
            Ok(result)
        } else {
            Err(reason.unwrap_or(Unavailable::NoBaseLod))
        }
    }
}

unsafe fn source(
    v: &Visual,
    object_slot: usize,
    r: usize,
    inv: Mat4,
    sheathed: bool,
) -> Result<Source, Unavailable> {
    unsafe {
        let model = field::<usize>(r, 0x80);
        let obj = v.objects.data as usize + object_slot * 16;
        if !read(model, 0x68) || field::<u8>(model, 0x60) != 1 {
            return Err(Unavailable::Loading);
        }
        let methods = field::<usize>(model, 0);
        let code = base()..base() + build().strings as usize;
        if !code.contains(&methods) || !read(methods, 40) {
            return Err(Unavailable::Renderer);
        }
        let slots = field::<[usize; 5]>(methods, 0);
        if [0, 2, 3, 4].iter().any(|&i| !code.contains(&slots[i])) {
            return Err(Unavailable::Renderer);
        }
        let kind: unsafe extern "system" fn(usize) -> u32 = std::mem::transmute(slots[0]);
        if kind(model) != 0x3000000 {
            return Err(Unavailable::Renderer);
        }
        let test = |slot: usize| {
            let method: unsafe extern "system" fn(usize) -> bool = std::mem::transmute(slots[slot]);
            method(model)
        };
        let (morph, skinned, cloth) = (test(2), test(3), test(4));
        let rigid = !morph && !skinned && !cloth;
        let vertices = field::<u32>(model, 0x38) as usize;
        let indices = field::<u32>(model, 0x30) as usize;
        let width = field::<u32>(model, 0x34) as usize;
        let mut uv = 0;
        let mut attributes = None;
        let (vertex, stride, local) =
            if sheathed && skinned && !morph && !cloth && field::<u32>(model, 0x3c) == 4 {
                // Two native streams, confirmed on animated stock crossbows:
                // UV0 on stream 0 and rest positions plus packed normals on 1.
                // Dynamic cloth and morph targets never enter this path.
                let attr = field::<Array<[u8; 6]>>(model, 0x40);
                if !attr.valid(256)
                    || attr.count != 3
                    || !read(attr.data as usize, 18)
                    || attr.view() != [[1, 1, 0, 0, 0, 3], [1, 3, 0, 0, 6, 4], [0, 2, 0, 0, 3, 2]]
                {
                    return Err(Unavailable::Format);
                }
                attributes = Some(Arc::from(attr.view()));
                let tex = field::<usize>(model, 0x50);
                let pos = field::<usize>(field::<usize>(model, 0x88), 0);
                let bytes = if build().vk.renderer == 0 { 0x18 } else { 0x1c };
                uv = field::<usize>(tex, 0);
                if uv == 0
                    || field::<u32>(tex, bytes) as usize != vertices * 4
                    || field::<u32>(pos, bytes) as usize != vertices * 20
                {
                    return Err(Unavailable::SizeMismatch);
                }
                (pos, 20, inv * matrix(field(r, 8)))
            } else if rigid {
                let attr = field::<Array<[u8; 6]>>(model, 0x40);
                if !attr.valid(256) || !read(attr.data as usize, 6 * attr.count as usize) {
                    return Err(Unavailable::Format);
                }
                let a = attr.view();
                if a.first().ok_or(Unavailable::Format)?[1..] != [1, 0, 0, 0, 3]
                    || a.iter().any(|a| a[0] != 0 || a[3] != 0)
                {
                    return Err(Unavailable::Format);
                }
                attributes = Some(Arc::from(a));
                (
                    field::<usize>(model, 0x50),
                    field::<u32>(model, 0x3c) as usize,
                    inv * matrix(field(r, 8)),
                )
            } else {
                let find: unsafe extern "system" fn(usize, usize) -> usize =
                    std::mem::transmute(at(build().find_cloth));
                let sim = find(obj, v.resource);
                if sim == 0 {
                    return Err(Unavailable::NoSimulation);
                }
                let layout = field::<usize>(sim, 8);
                if field::<u32>(layout, 0x38) as usize != vertices {
                    return Err(Unavailable::SizeMismatch);
                }
                (field::<usize>(sim, 24), 20, Mat4::IDENTITY)
            };
        if vertices == 0
            || vertices > LIMIT / 12
            || !(12..=512).contains(&stride)
            || indices == 0
            || !indices.is_multiple_of(3)
            || !matches!(width, 2 | 4)
        {
            return Err(Unavailable::Format);
        }
        let index = field::<usize>(model, 0x58);
        let ib = field::<usize>(index, 0);
        let vb = field::<usize>(vertex, 0);
        if ib == 0 || vb == 0 {
            return Err(Unavailable::MissingBuffer);
        }
        if build().vk.renderer != 0
            && (field::<u32>(vertex, 0x1c) as usize != stride * vertices
                || field::<u32>(index, 0x1c) as usize != indices
                || field::<u32>(index, 0x20) as usize != width)
        {
            return Err(Unavailable::SizeMismatch);
        }
        Ok(Source {
            object_slot,
            attributes,
            drawable: r,
            model,
            layout: Layout {
                local,
                vertices,
                split: uv != 0,
                lod: field::<u8>(obj, 8),
                stride,
                indices,
                width,
            },
            v: vb,
            i: ib,
            uv,
            stream: vertex,
        })
    }
}
impl Geometry {
    pub(crate) fn progress(&self, actor: Identity) -> u64 {
        self.updates.get(&actor).map_or(0, |p| p.revision)
    }
    pub(crate) fn late_completion(&self, actor: Identity) -> u64 {
        self.updates.get(&actor).map_or(0, |p| p.late)
    }
    fn detach(&mut self, key: (usize, Handle)) {
        if let Some(entry) = self.entries.remove(&key)
            && entry.pending()
        {
            self.draining.insert(key, Arc::downgrade(&entry.ticket));
        }
    }
    /// Seeing a replacement or a missing mesh invalidates outstanding work
    /// before a reused handle can acquire the result of a previous request.
    pub(in crate::engine) fn observe(&mut self, r: Recipient, v: &Visual) -> Option<u64> {
        let Some(e) = self.entries.get_mut(&r.key()) else {
            return Some(inspect(v, &[])?.0);
        };
        let current = if e.recipient == r {
            inspect(v, &e.draws).filter(|(_, confirmed)| *confirmed)
        } else {
            inspect(v, &[])
        }
        .map(|(signature, _)| signature);
        if e.recipient != r || Some(e.signature) != current {
            self.detach(r.key());
        } else {
            e.used = self.frame;
            // A cloth simulation or split stream may become readable without
            // replacing the model. Only a valid source set admits a transfer.
            e.notify(&mut self.revision, || unsafe { parts(v) }.is_ok());
            #[cfg(feature = "fx-trace")]
            e.trace_transfer();
            let progress = self.updates.entry(r.actor).or_default();
            progress.revision = progress.revision.max(e.notice);
            if e.ticket.can_recover() {
                progress.late = progress.late.max(e.notice);
            }
        }
        current
    }
    pub(in crate::engine) fn retry(&self, r: Recipient, deadline: Instant) -> bool {
        self.entries
            .get(&r.key())
            .is_none_or(|e| e.recipient != r || e.retry(deadline))
    }
    pub(in crate::engine) fn request_before(
        &mut self,
        v: &Visual,
        r: Recipient,
        deadline: Instant,
    ) {
        self.request_on_rig(v, r, deadline, Anchors::default(), false)
    }
    fn request_on_rig(
        &mut self,
        v: &Visual,
        r: Recipient,
        deadline: Instant,
        anchors: Anchors,
        refresh: bool,
    ) {
        let (visual, part) = r.key();
        if !valid(part) || !r.accepts(v) {
            return;
        }
        let current = self
            .entries
            .get_mut(&(visual, part))
            .filter(|e| e.recipient == r);
        let prior = current.as_ref().map_or(&[][..], |e| &e.draws[..]);
        let Some((signature, confirmed)) = inspect(v, prior) else {
            return;
        };
        let current = current.filter(|e| confirmed && e.signature == signature);
        // A confirmed but uncertain cloth contact permits one comparison
        // with a second sample. Preserve the previous mesh until delivery.
        let refresh_cloth = refresh && current.as_ref().is_some_and(|e| e.recapture());
        let allowed = refresh_cloth || current.as_ref().is_none_or(|e| e.retry(deadline));
        #[cfg(feature = "fx-trace")]
        let report_trigger = {
            let prior = current
                .as_ref()
                .map(|e| (e.serial, e.dynamic, e.ticket.can_recover()));
            move || {
                let Some((serial, dynamic, late)) = prior else {
                    return;
                };
                if refresh {
                    crate::log(format!(
                        "Belt refresh part={part:x} serial={serial} dynamic={dynamic} recapture={refresh_cloth}"
                    ));
                }
                if late && allowed {
                    crate::log(format!(
                        "Geometry late completion actor={:x} part={part:x} serial={serial} slot={:?} dynamic={dynamic}",
                        r.actor.root.handle, r.slot
                    ));
                }
            }
        };
        let mut retained = None;
        let mut refreshed = false;
        let mut delivery = Delivery::default();
        if let Some(e) = current {
            e.used = self.frame;
            if !allowed {
                #[cfg(feature = "fx-trace")]
                report_trigger();
                return;
            }
            delivery = e.ticket.next_request(refresh_cloth);
            refreshed = e.refreshed || refresh_cloth;
            retained = e.measured().map(|(s, pose, mesh)| (s, pose, mesh.clone()));
        }
        let start = Instant::now();
        if start >= deadline {
            #[cfg(feature = "fx-trace")]
            report_trigger();
            return;
        }
        #[cfg(feature = "fx-trace")]
        {
            delivery.timing.preparing = Some(start);
        }
        self.detach(r.key());
        let wait = self
            .draining
            .get(&r.key())
            .filter(|old| old.strong_count() != 0)
            .cloned()
            .map(Wait::Previous);
        self.serial = self.serial.wrapping_add(1);
        let e = self.entries.entry((visual, part)).or_insert(Entry {
            recipient: r,
            signature,
            serial: self.serial,
            capture: Capture {
                anchors,
                root: v.transform,
            },
            dynamic: false,
            retained,
            used: self.frame,
            deadline,
            ticket: Arc::new(delivery),
            draws: Vec::new(),
            wait,
            notice: 0,
            observations: 0,
            refreshed,
        });
        if e.wait.is_some() {
            #[cfg(feature = "fx-trace")]
            report_trigger();
            return;
        }
        let sources = unsafe { parts(v) };
        #[cfg(feature = "fx-trace")]
        let garment = (refresh && r.slot == Some(1)).then(|| (resource(v), v.objects.count));
        e.request_sources(sources.as_deref().map_err(|&issue| issue), v.resource);
        // Synchronous logging must not consume this request's preparation window.
        #[cfg(feature = "fx-trace")]
        report_trigger();
        #[cfg(feature = "fx-trace")]
        if let Some((resource, objects)) = garment {
            crate::log(format!(
                "Garment readback frame={} actor={:x} item={:x} part={part:x} resource={resource} objects={objects} sources={} first_unavailable={:?} serial={} start_left_us={} request_left_us={:?} admission_left_us={:?}",
                self.frame,
                r.actor.root.handle,
                r.item,
                sources.as_ref().map_or(0, Vec::len),
                sources.as_ref().err(),
                e.serial,
                remaining_us(deadline, start),
                e.ticket
                    .timing
                    .requested
                    .get()
                    .map(|&s| remaining_us(deadline, s)),
                e.ticket
                    .timing
                    .admission
                    .get()
                    .map(|&s| remaining_us(deadline, s))
            ));
        }
    }
}
impl Entry {
    fn request_sources(&mut self, sources: Result<&[Source], Unavailable>, resource: usize) {
        let Ok(sources) = sources else {
            if matches!(
                sources,
                Err(Unavailable::NoSimulation
                    | Unavailable::MissingBuffer
                    | Unavailable::SizeMismatch
                    | Unavailable::Transform)
            ) {
                self.wait = Some(Wait::Sources);
            }
            return;
        };
        self.dynamic = sources.iter().any(Source::cloth);
        let mut first = 0;
        let mut stream = 0;
        for p in sources {
            if let Some(attributes) = &p.attributes {
                self.draws.push(DrawPart {
                    object_slot: p.object_slot,
                    attributes: attributes.clone(),
                    vertices: p.layout.vertices,
                    drawable: p.drawable,
                    model: p.model,
                    first,
                    stream,
                    stride: p.layout.stride,
                    width: p.layout.width,
                    vertex: if p.layout.split { p.uv } else { p.v },
                    position: if p.layout.split { p.v } else { 0 },
                    index: p.i,
                    count: p.layout.indices,
                })
            }
            first += p.layout.indices / 3;
            stream += 2 + usize::from(p.layout.split);
        }
        if cfg!(feature = "no-graphics") || !SURFACES.prepare() {
            return;
        }
        let batch = Batch::new(sources, self.ticket.clone(), self.deadline);
        batch.request(Instant::now(), |batch| {
            if build().vk.renderer == 0 {
                dx11::submit(sources, batch, &mut self.wait)
            } else {
                vulkan::submit(sources, batch, resource, &mut self.wait)
            }
        });
    }
}
impl Geometry {
    // Draw filtering has no effect on the fit deadline. A GPU saturated
    // during loading may have discarded a readback before our first frame.
    // Only a live, already stowed pair may request these missing bytes.
    pub(in crate::engine) fn observe_draw(&mut self, v: &Visual, r: Recipient, reason: SkipMesh) {
        let key = r.key();
        let Some((deadline, round)) = draw_request(self.entries.get(&key), reason, Instant::now())
        else {
            return;
        };
        self.request_before(v, r, deadline);
        if let Some(e) = self.entries.get_mut(&key)
            && e.recipient == r
            && e.deadline == deadline
        {
            e.observations = round;
        }
    }
    pub(in crate::engine) fn verified(
        &self,
        v: &Visual,
        r: Recipient,
    ) -> Result<Verified<'_>, SkipMesh> {
        let e = self.entries.get(&r.key()).ok_or(SkipMesh::Missing)?;
        if e.recipient != r
            || !r.accepts(v)
            || inspect(v, &e.draws).ok_or(SkipMesh::Unsupported)? != (e.signature, true)
        {
            return Err(SkipMesh::Replaced);
        }
        if e.draws.is_empty() {
            return Err(SkipMesh::Unsupported);
        }
        let data = e.ticket.get().ok_or_else(|| {
            if e.pending() {
                SkipMesh::InFlight
            } else if Instant::now() >= e.deadline {
                SkipMesh::Expired
            } else {
                SkipMesh::Dropped
            }
        })?;
        Ok(Verified {
            mesh: data.draws.clone(),
            primary: data.mesh.clone(),
            parts: &e.draws,
            streams: &data.streams,
        })
    }
    pub(in crate::engine) fn measured(
        &self,
        v: &Visual,
        r: Recipient,
    ) -> Option<(u64, Capture, &Mesh)> {
        let e = self.entries.get(&r.key())?;
        if e.recipient != r || !r.accepts(v) || inspect(v, &e.draws)? != (e.signature, true) {
            return None;
        }
        e.measured()
    }
    pub(in crate::engine) fn captured(&self, v: &Visual, r: Recipient) -> Option<Sample> {
        let (serial, capture, mesh) = self.measured(v, r)?;
        let entry = self.entries.get(&r.key())?;
        let previous = entry
            .retained
            .as_ref()
            .filter(|(old, _, prior)| entry.dynamic && *old != serial && prior.len() == mesh.len())
            .map(|(_, pose, prior)| (prior.clone(), *pose));
        Some(Sample {
            serial,
            mesh: mesh.clone(),
            capture,
            previous,
        })
    }
    fn begin_frame(&mut self) {
        self.updates.clear();
        self.draining.retain(|_, prior| prior.strong_count() != 0);
        // The previous equipment sweep has ended. Drop the consumer, never
        // adopt its eventual result, and avoid duplicate staging on return.
        self.entries.retain(|&key, e| {
            if e.used == self.frame {
                return true;
            }
            if e.pending() {
                self.draining.insert(key, Arc::downgrade(&e.ticket));
            }
            false
        });
        self.frame += 1;
    }
    pub fn pump(&mut self) {
        self.begin_frame();
        if build().vk.renderer == 0 {
            dx11::pump()
        } else {
            vulkan::pump()
        }
        if !self.entries.is_empty() {
            let now = Instant::now();
            let mut bytes = 0;
            let mut count = 0;
            self.entries.retain(|_, e| {
                let disposable =
                    now >= e.deadline && !e.pending() && e.wait.is_none() && e.notice != 0;
                if disposable && e.ticket.get().is_some() {
                    e.retained = None;
                }
                bytes += e
                    .draws
                    .iter()
                    .map(|p| size_of::<DrawPart>() + size_of_val(&*p.attributes))
                    .sum::<usize>();
                let held = e
                    .retained
                    .as_ref()
                    .map_or(0, |(_, _, mesh)| mesh.len() * 36);
                bytes += e.ticket.get().map_or(held, |m| {
                    let extra = if Arc::ptr_eq(&m.mesh, &m.draws) {
                        0
                    } else {
                        m.draws.len()
                    };
                    (m.mesh.len() + extra) * 36 + m.streams.iter().map(Vec::len).sum::<usize>()
                });
                count += 1;
                !disposable || count <= 256 && bytes <= 64 << 20
            });
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expired_preparation_never_stages_or_authorizes_recovery() {
        let deadline = Instant::now() + Duration::from_millis(300);
        let early = deadline - Duration::from_micros(30);
        for now in [
            deadline,
            deadline + Duration::from_micros(3276),
            deadline + Duration::from_micros(3907),
        ] {
            let ticket = Ticket::default();
            Batch::new(&[], ticket.clone(), deadline)
                .request(now, |_| panic!("expired request reached renderer"));
            assert_eq!(Arc::strong_count(&ticket), 1);
            assert!(ticket.result.get().is_none());
            assert!(!ticket.can_recover());
            #[cfg(feature = "fx-trace")]
            {
                assert_eq!(ticket.timing.requested.get(), Some(&now));
                assert!(ticket.timing.admission.get().is_none());
                assert!(ticket.timing.submitted.get().is_none());
                assert_eq!(
                    ticket.timing.undelivered(deadline),
                    "expired-before-staging"
                );
            }
        }
        for now in [early, deadline, deadline + Duration::from_micros(3907)] {
            let ticket = Ticket::default();
            let mut admitted = None;
            Batch::new(&[], ticket.clone(), deadline)
                .request(early, |batch| admitted = Some(batch.admit(now)));
            assert_eq!(admitted, Some(now < deadline));
            assert!(ticket.result.get().is_none());
            assert!(!ticket.can_recover());
            #[cfg(feature = "fx-trace")]
            {
                assert_eq!(ticket.timing.requested.get(), Some(&early));
                assert_eq!(ticket.timing.admission.get(), Some(&now));
                assert!(ticket.timing.queue_to_submit_us().is_none());
                assert_eq!(
                    ticket.timing.undelivered(deadline),
                    if now < deadline {
                        "undelivered"
                    } else {
                        "expired-before-queue"
                    }
                );
            }
        }
        let orphan = Batch::new(&[], Ticket::default(), deadline);
        assert!(!orphan.admit(early));
    }

    #[cfg(feature = "fx-trace")]
    #[test]
    fn queue_to_submit_excludes_source_and_staging_preparation() {
        let start = Instant::now();
        let deadline = start + Duration::from_millis(300);
        let ticket = Ticket::default();
        let batch = Batch::new(&[], ticket.clone(), deadline);
        batch.request(start + Duration::from_millis(2), |batch| {
            assert!(batch.admit(start + Duration::from_millis(7)));
            assert!(ticket.timing.queue_to_submit_us().is_none());
            ticket
                .timing
                .submitted
                .set(start + Duration::from_millis(23))
                .unwrap();
        });
        assert_eq!(ticket.timing.queue_to_submit_us(), Some(16_000));
        assert!(ticket.timing.transferred.get().is_none());
    }
    #[cfg(feature = "fx-trace")]
    #[test]
    fn transfer_timing_distinguishes_submission_and_decoder_delays() {
        let deadline = Instant::now() + Duration::from_secs(30);
        let ticket = Ticket::default();
        let batch = Batch::new(&[], ticket.clone(), deadline);
        assert!(ticket.timing.submitted.get().is_none());
        batch.submitted();
        let submitted = *ticket.timing.submitted.get().unwrap();
        assert!(remaining_us(deadline, submitted) > 0);
        let completed = deadline - Duration::from_micros(825);
        assert!(batch.after_transfer(completed));
        assert!(!batch.after_transfer(deadline + Duration::from_millis(6)));
        assert_eq!(
            remaining_us(deadline, *ticket.timing.transferred.get().unwrap()),
            825
        );
        assert!(ticket.can_recover());
        let next = Arc::new(ticket.next_request(false));
        let recovery = Batch::new(&[], next.clone(), deadline);
        recovery.submitted();
        assert!(!recovery.after_transfer(deadline + Duration::from_millis(4)));
        assert_eq!(
            remaining_us(deadline, *next.timing.transferred.get().unwrap()),
            -4000
        );
        assert!(!next.can_recover());
    }

    #[test]
    fn an_unpublished_draw_never_becomes_a_contact_or_a_render_plan() {
        let mut objects = [0usize, 0];
        let mut v = Visual {
            objects: Array {
                data: objects.as_mut_ptr(),
                count: 1,
                capacity: 1,
            },
            resource: 1,
            transform: Transform {
                scale: Vec3::ONE,
                q: glam::Quat::IDENTITY,
                position: Vec3::ZERO,
            },
            ..Visual::default()
        };
        assert_eq!(unsafe { parts(&v) }.err(), Some(Unavailable::Loading));
        objects[1] = 2;
        assert_eq!(unsafe { parts(&v) }.err(), Some(Unavailable::NoBaseLod));
        v.transform.scale = Vec3::ZERO;
        assert_eq!(unsafe { parts(&v) }.err(), Some(Unavailable::Transform));
        std::hint::black_box(objects);
    }

    #[test]
    fn a_reused_visual_rejects_streaming_and_replacement_generations() {
        let mut model = [0u64; 13];
        let mut drawable = [0usize; 17];
        drawable[16] = model.as_mut_ptr() as usize;
        let mut objects = [drawable.as_mut_ptr() as usize, 0];
        let v = Visual {
            objects: Array {
                data: objects.as_mut_ptr(),
                capacity: 1,
                count: 1,
            },
            resource: 11,
            ..Visual::default()
        };
        let mut geometry = Geometry::default();
        let ticket = Ticket::default();
        let empty = Arc::new(Vec::new());
        assert!(
            ticket
                .set(Decoded {
                    mesh: empty.clone(),
                    draws: empty,
                    streams: Arc::new(vec![]),
                })
                .is_ok()
        );
        let r = Recipient::body(Identity {
            root: Part::new(9, &v),
            ..Default::default()
        });
        geometry.entries.insert(
            (v.key(), 9),
            Entry {
                recipient: r,
                signature: inspect(&v, &[]).unwrap().0,
                capture: Capture::default(),
                serial: 7,
                dynamic: false,
                retained: None,
                used: 1,
                deadline: Instant::now(),
                ticket,
                draws: vec![],
                wait: None,
                notice: 0,
                observations: 0,
                refreshed: false,
            },
        );
        assert_eq!(geometry.measured(&v, r).map(|m| m.0), Some(7));
        // During a cloth refresh the old triangles keep their own pose
        // and serial. Publish both new values atomically on completion.
        let e = geometry.entries.get_mut(&(v.key(), 9)).unwrap();
        e.retained = Some((e.serial, e.capture, e.ticket.get().unwrap().mesh.clone()));
        e.dynamic = true;
        e.serial = 8;
        e.capture.root.position = Vec3::Y;
        e.ticket = Ticket::default();
        // Late cloth bytes cannot replace the retained pose or authorize
        // a cloth comparison. A fresh capture must supply its own anchors.
        Batch::new(&[], e.ticket.clone(), e.deadline).process();
        e.notify(&mut geometry.revision, || unreachable!());
        assert!(e.ticket.can_recover());
        assert!(!e.recapture());
        assert_eq!(e.measured().unwrap().0, 7);
        let new = Arc::new(e.ticket.next_request(false));
        assert!(new.recovery);
        e.ticket = new.clone();
        assert_eq!(geometry.measured(&v, r).map(|m| m.0), Some(7));
        let first = geometry.captured(&v, r).unwrap();
        assert_eq!(first.capture.root.position, Vec3::ZERO);
        assert!(first.previous.is_none());
        let mesh = Arc::new(Vec::new());
        assert!(
            new.set(Decoded {
                mesh: mesh.clone(),
                draws: mesh,
                streams: Arc::new(vec![]),
            })
            .is_ok()
        );
        assert_eq!(geometry.measured(&v, r).map(|m| m.0), Some(8));
        let next = geometry.captured(&v, r).unwrap();
        assert_eq!(next.capture.root.position, Vec3::Y);
        assert_eq!(next.previous.unwrap().1.root.position, Vec3::ZERO);
        model[12] = 1;
        assert!(geometry.measured(&v, r).is_none());
        model[12] = 0;
        assert_eq!(geometry.measured(&v, r).map(|m| m.0), Some(8));
        drawable[16] = 0;
        assert!(geometry.measured(&v, r).is_none());
        std::hint::black_box((model, drawable));
    }
    #[test]
    fn static_stream_replacements_invalidate_tickets_on_the_same_object() {
        let vb = std::cell::Cell::new(0x30000usize);
        let ib = std::cell::Cell::new(0x40000usize);
        let pos = std::cell::Cell::new(0x50000usize);
        let position = pos.as_ptr() as usize;
        let mut model = [0usize; 18];
        let mut attributes = [[1u8, 1, 0, 0, 0, 3], [1, 3, 0, 0, 6, 4], [0, 2, 0, 0, 3, 2]];
        model[6] = 3 | (2 << 32);
        model[7] = 3 | (4 << 32);
        model[8] = attributes.as_mut_ptr() as usize;
        model[9] = 3 | (3 << 32);
        model[10] = vb.as_ptr() as usize;
        model[11] = ib.as_ptr() as usize;
        model[12] = 1;
        model[17] = (&raw const position) as usize;
        let mut drawable = [0usize; 17];
        drawable[16] = model.as_mut_ptr() as usize;
        let mut objects = [drawable.as_mut_ptr() as usize, 0];
        let v = Visual {
            objects: Array {
                data: objects.as_mut_ptr(),
                capacity: 1,
                count: 1,
            },
            resource: 1,
            ..Default::default()
        };
        let actor = Identity {
            owner: 2,
            world: 3,
            root: Part {
                handle: 1,
                model: 4,
                scene: 5,
                resource: 6,
                skeleton: 7,
                rig: 8,
                bones: 9,
                count: 42,
            },
        };
        let part = Part::new(15, &v);
        let r = Recipient::slot(actor, 3, 21, part);
        let mut geo = Geometry::default();
        let ticket = Ticket::default();
        assert!(
            ticket
                .set(Decoded {
                    mesh: Arc::default(),
                    draws: Arc::default(),
                    streams: Arc::default()
                })
                .is_ok()
        );
        let draw = DrawPart {
            object_slot: 0,
            attributes: Arc::from(attributes),
            vertices: 3,
            drawable: objects[0],
            model: drawable[16],
            first: 0,
            stream: 0,
            stride: 20,
            width: 2,
            vertex: vb.get(),
            position: pos.get(),
            index: ib.get(),
            count: 3,
        };
        let signature = inspect(&v, &[]).unwrap().0;
        let entry = || Entry {
            recipient: r,
            signature,
            serial: 19,
            capture: Capture::default(),
            dynamic: false,
            retained: None,
            used: 0,
            deadline: Instant::now(),
            ticket: ticket.clone(),
            draws: vec![draw.clone()],
            wait: None,
            notice: 0,
            observations: 0,
            refreshed: false,
        };
        let pending = || {
            let e = Entry {
                ticket: Ticket::default(),
                ..entry()
            };
            let batch = Batch::new(&[], e.ticket.clone(), e.deadline);
            let mut g = Geometry::default();
            g.entries.insert(r.key(), e);
            (g, batch)
        };
        // Reuse the same model, part address and all three streams for a
        // different item while the producer is still retiring.
        let (mut replaced, old) = pending();
        let replacement = Recipient::slot(actor, 3, 22, part);
        assert_eq!(replacement.key(), r.key());
        assert_eq!(replaced.observe(replacement, &v), Some(signature));
        assert!(!old.after_transfer(old.deadline));
        assert!(old.ticket.result.get().is_none());
        assert_eq!(replaced.progress(actor), 0);
        assert_eq!(replaced.late_completion(actor), 0);
        assert!(replaced.entries.is_empty());
        drop(old);

        // A change to the secondary position stream invalidates even a
        // positive completion received before the next ECS observation.
        let (mut changed, old) = pending();
        assert!(!old.after_transfer(old.deadline));
        assert!(old.ticket.can_recover());
        drop(old);
        let prior = pos.replace(pos.get() + 1);
        assert!(changed.observe(r, &v).is_none());
        pos.set(prior);
        assert!(changed.entries.is_empty());
        assert_eq!(changed.progress(actor), 0);
        assert_eq!(changed.late_completion(actor), 0);

        let (mut late, old) = pending();
        let later = old.deadline + Duration::from_secs(10);
        assert_eq!(late.observe(r, &v), Some(signature));
        assert_eq!(late.progress(actor), 0);
        assert!(!late.retry(r, later));
        assert!(!old.after_transfer(old.deadline));
        late.observe(r, &v);
        assert_eq!(late.progress(actor), 0);
        assert_eq!(late.late_completion(actor), 0);
        drop(old);
        late.observe(r, &v);
        late.observe(r, &v);
        assert_eq!(late.progress(actor), 1);
        assert_eq!(late.late_completion(actor), 1);
        assert_eq!(late.late_completion(Identity { world: 4, ..actor }), 0);
        assert!(late.captured(&v, r).is_none());
        assert!(matches!(late.verified(&v, r), Err(SkipMesh::Expired)));
        let e = late.entries.get_mut(&r.key()).unwrap();
        assert!(!e.retry(e.deadline));
        assert!(e.retry(later));
        let (deadline, _) = draw_request(Some(e), SkipMesh::Expired, later).unwrap();
        assert_eq!(deadline - later, Duration::from_millis(300));
        // A deferred admission carries the same one-capture limit.
        e.ticket = Arc::new(e.ticket.next_request(false));
        e.wait = Some(Wait::Previous(Weak::new()));
        e.notice = 0;
        e.notify(&mut late.revision, || unreachable!());
        assert!(e.retry(deadline));
        e.ticket = Arc::new(e.ticket.next_request(false));
        e.wait = None;
        e.notice = 0;
        let second = Batch::new(&[], e.ticket.clone(), deadline);
        assert!(!second.after_transfer(deadline));
        drop(second);
        e.notify(&mut late.revision, || unreachable!());
        assert_eq!(e.notice, 0);
        assert!(!e.retry(deadline));
        assert!(draw_request(Some(e), SkipMesh::Expired, later).is_none());
        late.begin_frame();
        late.observe(r, &v);
        assert_eq!(late.late_completion(actor), 0);

        geo.entries.insert(r.key(), entry());
        for _ in 0..360 {
            geo.begin_frame();
            assert_eq!(geo.observe(r, &v), Some(signature));
            assert!(geo.verified(&v, r).is_ok());
            assert!(!geo.retry(r, Instant::now() + Duration::from_millis(300)));
            assert!(Arc::ptr_eq(&geo.entries[&r.key()].ticket, &ticket));
        }
        for stream in [&vb, &ib] {
            let prior = stream.replace(0);
            assert_ne!(inspect(&v, &[]).unwrap().0, signature);
            assert!(!draw.matches(objects[0], drawable[16]));
            stream.set(prior);
        }
        // The renderer can mention one object more than once, e.g. in
        // separate LOD entries. One matching stream must not confirm both.
        let mut aliases = [objects[0], 0, objects[0], 1];
        let repeated = Visual {
            objects: Array {
                data: aliases.as_mut_ptr(),
                capacity: 2,
                count: 2,
            },
            resource: 1,
            ..Default::default()
        };
        let mut draws = [draw.clone(), draw.clone()];
        draws[1].object_slot = 1;
        assert!(inspect(&repeated, &draws).unwrap().1);
        draws[1].index += 1;
        assert!(!inspect(&repeated, &draws).unwrap().1);

        attributes[1][5] = 0;
        assert!(matches!(geo.verified(&v, r), Err(SkipMesh::Replaced)));
        assert!(geo.observe(r, &v).is_none());
        attributes[1][5] = 4;
        assert!(geo.measured(&v, r).is_none());
        let mut fresh = entry();
        fresh.used = geo.frame;
        geo.entries.insert(r.key(), fresh);
        assert!(draw.matches(objects[0], drawable[16]));
        model[7] = 3 | (20 << 32);
        assert!(!draw.matches(objects[0], drawable[16]));
        model[7] = 3 | (4 << 32);
        std::hint::black_box(&attributes);
        for stream in [&vb, &ib, &pos] {
            let prior = stream.get();
            stream.set(prior + 1);
            assert_eq!(inspect(&v, &[]), Some((signature, true)));
            assert!(matches!(geo.verified(&v, r), Err(SkipMesh::Replaced)));
            assert!(geo.captured(&v, r).is_none());
            assert!(geo.observe(r, &v).is_none());
            stream.set(prior);
            assert!(geo.measured(&v, r).is_none());
            let mut replacement = entry();
            replacement.used = geo.frame;
            geo.entries.insert(r.key(), replacement);
        }
        for replacement in [
            Recipient::slot(actor, 4, 21, part),
            Recipient::slot(actor, 3, 22, part),
            Recipient::dummy(actor, 3, 21, (1, 1), part),
        ]
        .into_iter()
        .chain(
            part.successors()
                .map(|new_part| Recipient::slot(actor, 3, 21, new_part)),
        )
        .chain(
            [
                Identity { world: 2, ..actor },
                Identity { owner: 6, ..actor },
            ]
            .into_iter()
            .chain(
                actor
                    .root
                    .successors()
                    .map(|root| Identity { root, ..actor }),
            )
            .map(|a| Recipient::slot(a, 3, 21, part)),
        ) {
            assert!(geo.captured(&v, replacement).is_none());
            let draw = geo.verified(&v, replacement);
            if replacement.key() == r.key() {
                assert!(matches!(draw, Err(SkipMesh::Replaced)));
            } else {
                assert!(matches!(draw, Err(SkipMesh::Missing)));
            }
        }
        let prior = Recipient::dummy(actor, 3, 21, (1, 1), part);
        geo.entries.get_mut(&r.key()).unwrap().recipient = prior;
        assert!(geo.captured(&v, prior).is_some());
        for allocation in [(2, 1), (1, 2)] {
            assert!(
                geo.captured(&v, Recipient::dummy(actor, 3, 21, allocation, part))
                    .is_none()
            );
        }
        geo.begin_frame();
        geo.begin_frame();
        assert!(geo.captured(&v, prior).is_none());
        std::hint::black_box((vb, ib, pos, position, model, drawable, objects));
    }
    #[test]
    fn dropped_readback_never_authorizes_another_without_new_input() {
        let now = Instant::now();
        let deadline = now + Duration::from_millis(300);
        let newer = deadline + Duration::from_millis(50);
        let mut e = Entry {
            dynamic: false,
            retained: None,
            serial: 1,
            capture: Capture::default(),
            recipient: Recipient::default(),
            signature: 0,
            used: 1,
            deadline,
            ticket: Ticket::default(),
            draws: vec![],
            wait: None,
            notice: 0,
            observations: 0,
            refreshed: false,
        };
        let outstanding = e.ticket.clone();
        assert!(!e.retry(deadline));
        assert!(!e.retry(newer));
        drop(outstanding);
        assert!(!e.retry(deadline));
        assert!(!e.retry(newer));
        e.deadline = now;
        assert!(!e.retry(now));
        let mut revision = 0;
        e.retained = Some((7, Capture::default(), Arc::default()));
        Batch::new(&[], e.ticket.clone(), now)
            .request(now, |_| panic!("expired refresh reached renderer"));
        e.notify(&mut revision, || unreachable!());
        assert_eq!(e.measured().unwrap().0, 7);
        assert_eq!(revision, 0);
        assert!(!e.retry(newer));
        assert!(draw_request(Some(&e), SkipMesh::Expired, newer).is_none());
        e.request_sources(Err(Unavailable::NoSimulation), 0);
        assert!(matches!(e.wait, Some(Wait::Sources)));
        e.notify(&mut revision, || false);
        assert!(!e.retry(newer));
        e.notify(&mut revision, || true);
        assert!(e.retry(newer));
        e.notify(&mut revision, || panic!("repeated source probe"));
        assert_eq!(revision, 1);
        let _ = e.ticket.set(Decoded {
            mesh: Arc::new(Vec::new()),
            draws: Arc::new(Vec::new()),
            streams: Arc::new(Vec::new()),
        });
        assert!(!e.retry(newer));
    }
    #[test]
    fn returning_recipient_waits_for_retirement_without_adopting_the_old_result() {
        let now = Instant::now();
        let mut geometry = Geometry::default();
        let old = Entry {
            dynamic: false,
            retained: None,
            serial: 1,
            capture: Capture::default(),
            recipient: Recipient::default(),
            signature: 0,
            used: 1,
            deadline: now,
            ticket: Ticket::default(),
            draws: vec![],
            wait: None,
            notice: 0,
            observations: 0,
            refreshed: false,
        };
        let key = old.recipient.key();
        let producer = old.ticket.clone();
        geometry.begin_frame();
        geometry.entries.insert(key, old);
        geometry.begin_frame();
        assert!(geometry.entries[&key].pending());
        geometry.begin_frame();
        assert!(geometry.entries.is_empty());
        assert_eq!(Arc::strong_count(&producer), 1);
        let mut returned = Entry {
            dynamic: false,
            retained: None,
            serial: 2,
            capture: Capture::default(),
            recipient: Recipient::default(),
            signature: 0,
            used: 3,
            deadline: now,
            ticket: Ticket::default(),
            draws: vec![],
            wait: Some(Wait::Previous(geometry.draining[&key].clone())),
            notice: 0,
            observations: 0,
            refreshed: false,
        };
        let later = now + Duration::from_secs(120);
        for _ in 0..360 {
            returned.notify(&mut geometry.revision, || unreachable!());
            assert!(draw_request(Some(&returned), SkipMesh::Expired, later).is_none());
        }
        assert_eq!(returned.notice, 0);
        assert!(
            producer
                .set(Decoded {
                    mesh: Arc::default(),
                    draws: Arc::default(),
                    streams: Arc::default()
                })
                .is_ok()
        );
        assert!(returned.measured().is_none());
        drop(producer);
        returned.notify(&mut geometry.revision, || unreachable!());
        returned.notify(&mut geometry.revision, || unreachable!());
        assert_eq!(geometry.revision, 1);
        assert!(returned.measured().is_none());
        let (end, round) = draw_request(Some(&returned), SkipMesh::Expired, later).unwrap();
        assert_eq!(end - later, Duration::from_millis(300));
        assert_eq!(round, 1);
        returned.observations = 5;
        assert!(draw_request(Some(&returned), SkipMesh::Dropped, later).is_none());
        assert!(draw_request(Some(&returned), SkipMesh::Replaced, later).is_some());
        geometry.begin_frame();
        assert!(geometry.draining.is_empty());
    }
    #[test]
    fn composite_draws_validate_indices_and_auxiliary_uv_streams() {
        let main = Layout {
            local: Mat4::IDENTITY,
            vertices: 3,
            stride: 20,
            indices: 3,
            width: 2,
            lod: 0,
            split: true,
        };
        let lod = Layout {
            local: Mat4::from_translation(Vec3::X),
            stride: 24,
            width: 4,
            lod: 1,
            split: false,
            ..main
        };
        let mut b = Batch {
            layouts: vec![main, lod],
            bytes: vec![
                vec![0; 60],
                vec![0, 0, 1, 0, 2, 0],
                vec![0; 12],
                vec![0; 72],
                vec![0, 0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0],
            ],
            ticket: Ticket::default(),
            deadline: Instant::now(),
        };
        assert_eq!(b.decode().unwrap(), [[Vec3::ZERO; 3], [Vec3::X; 3]]);
        for (stream, index) in [(1, 4), (4, 8)] {
            b.bytes[stream][index] = 3;
            assert!(b.decode().is_none());
            b.bytes[stream][index] = 2;
        }
        b.bytes[2].pop();
        assert!(b.decode().is_none());
    }
}
