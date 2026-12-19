//! Serialize staging copies with the game's immediate context. DO_NOT_WAIT
//! prevents a queued GPU frame from stalling the animation or game loop.
use super::*;
use std::sync::{
    Mutex,
    atomic::{AtomicUsize, Ordering},
};
use windows::Win32::Graphics::{Direct3D11::*, Dxgi::DXGI_ERROR_WAS_STILL_DRAWING};
use windows::core::Interface;

struct Stream {
    source: ID3D11Buffer,
    staging: ID3D11Buffer,
    bytes: u32,
}
struct Work {
    batch: Batch,
    buffers: Vec<Stream>,
    sent: bool,
    advanced: bool,
}
struct Renderer {
    context: ID3D11DeviceContext,
    counts: Counts,
    jobs: Vec<Work>,
}
static RENDERER: Mutex<Option<Renderer>> = Mutex::new(None);
// No system vtable is changed. Only a game packet using exactly the
// immediate context which owns our staging buffers can advance these jobs.
static REQUEST: AtomicUsize = AtomicUsize::new(0);
static OTHER: AtomicUsize = AtomicUsize::new(0);
#[derive(Default)]
struct Counts {
    requested: usize,
    submitted: usize,
    read: usize,
    failed: usize,
    expired: usize,
}
impl Counts {
    // A failed Map can arrive after the deadline too. Only a full set
    // of successful maps grants a fresh capture to a late recipient.
    fn completed(&mut self, batch: &Batch, streams: usize, now: Instant) -> bool {
        if streams == 0 || batch.bytes.len() != streams {
            self.failed += 1;
            false
        } else if !batch.after_transfer(now) {
            self.expired += 1;
            false
        } else {
            self.read += 1;
            true
        }
    }

    fn report(&self) {
        static REPORTS: AtomicUsize = AtomicUsize::new(0);
        let other = OTHER.swap(0, Ordering::Relaxed);
        let n = REPORTS.fetch_add(1, Ordering::Relaxed);
        if n < 12 || n.is_power_of_two() {
            crate::log(format!(
                "Geometry DX11 requests={} submitted={} read={} failed={} expired={} other_context={other}",
                self.requested, self.submitted, self.read, self.failed, self.expired
            ));
        }
    }
}

impl Work {
    fn live(&self, now: Instant) -> bool {
        self.batch.deadline > now && Arc::strong_count(&self.batch.ticket) > 1
    }
    fn retain(&self, now: Instant) -> bool {
        // A lost customer cancels delivery only. After CopySubresourceRegion
        // keep the staging buffers until the nonblocking map has resolved.
        self.sent || self.live(now)
    }
    fn defer(&self, now: Instant, available: usize) -> bool {
        self.sent && self.live(now) && available == 0
    }
    unsafe fn advance(&mut self, ctx: &ID3D11DeviceContext) -> bool {
        unsafe {
            if !self.sent {
                for b in &self.buffers {
                    let region = D3D11_BOX {
                        left: 0,
                        top: 0,
                        front: 0,
                        right: b.bytes,
                        bottom: 1,
                        back: 1,
                    };
                    ctx.CopySubresourceRegion(&b.staging, 0, 0, 0, 0, &b.source, 0, Some(&region));
                }
                self.sent = true;
                #[cfg(feature = "fx-trace")]
                self.batch.submitted();
                return false;
            }
            for b in &self.buffers[self.batch.bytes.len()..] {
                let mut map = D3D11_MAPPED_SUBRESOURCE::default();
                if let Err(e) = ctx.Map(
                    &b.staging,
                    0,
                    D3D11_MAP_READ,
                    D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32,
                    Some(&mut map),
                ) {
                    return e.code() != DXGI_ERROR_WAS_STILL_DRAWING;
                }
                let bytes = if self.live(Instant::now()) {
                    std::slice::from_raw_parts(map.pData.cast(), b.bytes as usize).to_vec()
                } else {
                    Vec::new()
                };
                self.batch.bytes.push(bytes);
                ctx.Unmap(&b.staging, 0);
            }
            true
        }
    }
}
pub(in crate::engine) fn dispatch(state: usize) {
    let wanted = REQUEST.load(Ordering::Acquire);
    if wanted == 0 {
        return;
    }
    let ctx = unsafe { field::<usize>(state, 0x48) };
    if ctx != wanted {
        OTHER.fetch_add(1, Ordering::Relaxed);
        return;
    }
    let Ok(mut lock) = RENDERER.try_lock() else {
        return;
    };
    let Some(r) = lock.as_mut().filter(|r| r.context.as_raw() as usize == ctx) else {
        return;
    };
    if !claim(&REQUEST, ctx) {
        return;
    }
    let mut i = 0;
    while i < r.jobs.len() {
        let job = &mut r.jobs[i];
        if !job.retain(Instant::now()) {
            r.counts.expired += 1;
            r.jobs.swap_remove(i);
        } else if job.advanced || job.defer(Instant::now(), SURFACES.available()) {
            i += 1;
        } else {
            job.advanced = true;
            let sent = job.sent;
            if unsafe { job.advance(&r.context) } {
                let job = r.jobs.swap_remove(i);
                if r.counts
                    .completed(&job.batch, job.buffers.len(), Instant::now())
                {
                    job.batch.finish()
                }
            } else {
                r.counts.submitted += usize::from(!sent && job.sent);
                i += 1;
            }
        }
    }
}
fn claim(request: &AtomicUsize, ctx: usize) -> bool {
    ctx != 0
        && request
            .compare_exchange(ctx, 0, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
}
fn room(state: Option<&Renderer>, bytes: usize) -> bool {
    let Some(r) = state else {
        return bytes <= STAGING;
    };
    r.jobs.len() < JOBS
        && r.jobs
            .iter()
            .flat_map(|w| &w.buffers)
            .map(|b| b.bytes as usize)
            .sum::<usize>()
            + bytes
            <= STAGING
}
pub(super) fn available(bytes: usize) -> bool {
    crate::engine::hooks::DRAW.active()
        && RENDERER.try_lock().is_ok_and(|r| room(r.as_ref(), bytes))
}
pub(super) fn submit(parts: &[Source], batch: Batch, wait: &mut Option<Wait>) {
    if !crate::engine::hooks::DRAW.active() {
        return;
    }
    let bytes = parts.iter().flat_map(Source::buffers).map(|t| t.1).sum();
    let Ok(mut state) = RENDERER.try_lock() else {
        *wait = Some(Wait::DirectX(bytes));
        return;
    };
    if !room(state.as_ref(), bytes) {
        *wait = Some(Wait::DirectX(bytes));
        return;
    }
    unsafe {
        let mut buffers = Vec::new();
        let mut owner = None;
        for p in parts {
            if field::<usize>(p.v, 0) == 0 || field::<usize>(p.v, 0) != field::<usize>(p.i, 0) {
                return;
            }
            for (ptr, bytes, flag) in p.buffers() {
                if field::<usize>(ptr, 0) != field::<usize>(p.i, 0) {
                    return;
                }
                let raw = ptr as *mut _;
                let Some(buffer) = ID3D11Buffer::from_raw_borrowed(&raw) else {
                    return;
                };
                let mut desc = D3D11_BUFFER_DESC::default();
                buffer.GetDesc(&mut desc);
                if desc.ByteWidth < bytes as u32
                    || desc.ByteWidth > LIMIT as u32
                    || (flag != 0 && desc.BindFlags & flag == 0)
                {
                    return;
                }
                let Ok(device) = buffer.GetDevice() else {
                    return;
                };
                if owner.as_ref().is_some_and(|d| d != &device) {
                    return;
                }
                let desc = D3D11_BUFFER_DESC {
                    ByteWidth: bytes as u32,
                    Usage: D3D11_USAGE_STAGING,
                    CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                    ..Default::default()
                };
                let mut dst = None;
                if device.CreateBuffer(&desc, None, Some(&mut dst)).is_err() {
                    return;
                }
                let Some(staging) = dst else { return };
                owner = Some(device);
                buffers.push(Stream {
                    source: buffer.clone(),
                    staging,
                    bytes: bytes as u32,
                });
            }
        }
        let Some(device) = owner else { return };
        let Ok(ctx) = device.GetImmediateContext() else {
            return;
        };
        let r = state.get_or_insert_with(|| Renderer {
            context: ctx.clone(),
            counts: Counts::default(),
            jobs: Vec::new(),
        });
        if r.context == ctx && batch.admit(Instant::now()) {
            r.jobs.push(Work {
                batch,
                buffers,
                sent: false,
                advanced: false,
            });
            r.counts.requested += 1;
            REQUEST.store(ctx.as_raw() as usize, Ordering::Release);
        }
    }
}
pub(in crate::engine) fn reset() {
    let mut lock = RENDERER.lock().unwrap_or_else(|e| e.into_inner());
    REQUEST.store(0, Ordering::Release);
    if let Some(r) = lock.take() {
        r.counts.report();
    }
}
pub(super) fn pump() {
    let Ok(mut lock) = RENDERER.try_lock() else {
        return;
    };
    let Some(r) = lock.as_mut() else {
        return;
    };
    let now = Instant::now();
    let old = r.jobs.len();
    r.jobs.retain_mut(|job| {
        job.advanced = false;
        job.retain(now)
    });
    r.counts.expired += old - r.jobs.len();
    if r.jobs.is_empty() || !crate::engine::hooks::DRAW.active() {
        REQUEST.store(0, Ordering::Release);
        r.counts.report();
        *lock = None;
    } else {
        REQUEST.store(r.context.as_raw() as usize, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_complete_set_of_successful_maps_reports_a_late_transfer() {
        let mut counts = Counts::default();
        let ticket = Ticket::default();
        let deadline = Instant::now();
        let mut batch = Batch::new(&[], ticket.clone(), deadline);
        batch.bytes = vec![vec![1], vec![]];
        assert!(!counts.completed(&batch, 3, deadline));
        assert!(ticket.result.get().is_none());
        batch.bytes.push(vec![]);
        assert!(!counts.completed(&batch, 3, deadline));
        assert!(ticket.can_recover());
        assert!(ticket.get().is_none());
        let other = Ticket::default();
        batch.ticket = other.clone();
        batch.bytes = vec![vec![1]; 3];
        assert!(counts.completed(&batch, 3, deadline - Duration::from_millis(1)));
        assert!(other.result.get().is_none());
        assert_eq!((counts.failed, counts.expired, counts.read), (1, 1, 1));
        drop(other);
        assert!(!counts.completed(&batch, 3, deadline));
        assert!(batch.ticket.result.get().is_none());
    }

    #[test]
    fn submitted_staging_outlives_both_its_consumer_and_its_deadline() {
        let ticket = Ticket::default();
        let deadline = Instant::now() + Duration::from_millis(300);
        let mut job = Work {
            batch: Batch::new(&[], ticket.clone(), deadline),
            buffers: vec![],
            sent: false,
            advanced: false,
        };
        assert!(job.live(deadline - Duration::from_millis(1)));
        assert!(!job.live(deadline));
        assert!(!job.retain(deadline));
        job.sent = true;
        assert!(job.defer(deadline - Duration::from_millis(1), 0));
        assert!(!job.defer(deadline - Duration::from_millis(1), 1));
        assert!(!job.defer(deadline, 0));
        drop(ticket);
        assert!(!job.defer(deadline - Duration::from_millis(1), 0));
        assert!(!job.live(deadline - Duration::from_millis(1)));
        assert!(job.retain(deadline));
    }
    #[test]
    fn only_a_matching_immediate_context_can_consume_a_pending_dispatch() {
        let request = AtomicUsize::new(17);
        assert!(!claim(&request, 16));
        assert!(claim(&request, 17));
        assert!(!claim(&request, 17));
        assert!(!claim(&request, 0));
        request.store(18, Ordering::Release);
        assert!(!claim(&request, 17));
        assert!(claim(&request, 18));
    }
}
