//! Submit reads only on the game's serialised graphics queue. No device
//! recreation, queue-idle waits, or dependence on presentation overlays.
mod cloth;
mod fragments;
mod staging;
use super::{Batch, Instant, LIMIT, Source, Wait};
use crate::engine::{
    at, base, build, field,
    hooks::{self, QUEUE},
    read,
};
use ash::vk::Handle;
use ash::{Device, vk};
pub(crate) use fragments::draw_part;
use staging::Submission;
use std::mem::transmute;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use windows_sys::{Win32::System::LibraryLoader::*, core::w};

// A lost device cannot accept new work. The game terminates on device loss,
// so the latch is process-wide. Never try to recreate the game's device.
static LOST: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub(crate) fn device_lost() -> bool {
    LOST.load(Ordering::Acquire)
}
fn lost_once(latch: &std::sync::atomic::AtomicBool, error: vk::Result) -> bool {
    error == vk::Result::ERROR_DEVICE_LOST && !latch.swap(true, Ordering::AcqRel)
}
fn report(error: &vk::Result) {
    if lost_once(&LOST, *error) {
        crate::log("Vulkan DEVICE_LOST observed. VE graphics work stopped.");
    }
}

static RUNTIME: Mutex<Option<Queue>> = Mutex::new(None);
// A session can end while the game still uses its device. A local snapshot
// must neither wait for renderer work nor call the retired device.
#[cfg(feature = "fx-trace")]
#[derive(Default, Debug, PartialEq, Eq)]
struct Usage {
    jobs: usize,
    submitted: usize,
    uncertain: usize,
    staging_bytes: u64,
}

#[cfg(feature = "fx-trace")]
fn usage(queue: &Mutex<Option<Queue>>) -> Option<Usage> {
    let lock = queue.try_lock().ok()?;
    let Some(q) = lock.as_ref() else {
        return Some(Usage::default());
    };
    Some(Usage {
        jobs: q.jobs.len(),
        submitted: q
            .jobs
            .iter()
            .filter(|j| j.status == Submission::Pending)
            .count(),
        uncertain: q
            .jobs
            .iter()
            .filter(|j| j.status == Submission::Uncertain)
            .count(),
        staging_bytes: q.jobs.iter().map(|j| j.allocated).sum(),
    })
}

#[cfg(feature = "fx-trace")]
static FULL: AtomicUsize = AtomicUsize::new(0);

#[cfg(feature = "fx-trace")]
pub(super) fn report_shutdown() {
    let queue = usage(&RUNTIME).map_or_else(
        || "jobs=unknown submitted=unknown uncertain=unknown staging_bytes=unknown".to_owned(),
        |s| {
            format!(
                "jobs={} submitted={} uncertain={} staging_bytes={}",
                s.jobs, s.submitted, s.uncertain, s.staging_bytes
            )
        },
    );
    let pages = fragments::usage().map_or_else(
        || "fragment_pages=unknown fragment_bytes=unknown".to_owned(),
        |(count, bytes)| format!("fragment_pages={count} fragment_bytes={bytes}"),
    );
    crate::log(format!(
        "Geometry Vulkan shutdown {queue} {pages} queue_full={} device_lost={}",
        FULL.load(Ordering::Relaxed),
        device_lost()
    ));
}

static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
struct Gpu {
    state: usize,
    renderer: usize,
    device: Device,
    queue: vk::Queue,
    family: u32,
    properties: vk::PhysicalDeviceMemoryProperties,
}
impl Gpu {
    unsafe fn open() -> Option<Self> {
        unsafe {
            let renderer = field::<usize>(at(build().vk.renderer), 0);
            let state = field::<usize>(renderer, 0x4278);
            let queues = field::<usize>(state, 0x8a8);
            if state == 0 || queues == 0 || field::<usize>(queues, 0) != state {
                return None;
            }
            let family = field::<u32>(queues, 0x450);
            let queue = vk::Queue::from_raw(field(queues, 0x458));
            let logical = vk::Device::from_raw(field(state, 0x3d0));
            let instance = field::<usize>(queues, 0x130);
            let physical = vk::PhysicalDevice::from_raw(field(queues, 0x138));
            let resolver = field::<usize>(instance, 0x48);
            if logical.is_null()
                || queue.is_null()
                || field::<usize>(queues, 0x460) == 0
                || family >= 64
                || resolver == 0
                || physical.is_null()
            {
                return None;
            }
            let resolve: vk::PFN_vkGetDeviceProcAddr = transmute(resolver);
            let forward = resolve(logical, c"vkQueueSubmit2KHR".as_ptr())? as usize;
            if field::<usize>(state, 0x420) != forward
                || field::<usize>(state, 0x520)
                    != resolve(logical, c"vkCreateBuffer".as_ptr())? as usize
            {
                return None;
            }
            let get_memory: vk::PFN_vkGetPhysicalDeviceMemoryProperties =
                transmute(GetProcAddress(
                    GetModuleHandleW(w!("vulkan-1.dll")),
                    c"vkGetPhysicalDeviceMemoryProperties".as_ptr().cast(),
                )?);
            let mut properties = vk::PhysicalDeviceMemoryProperties::default();
            get_memory(physical, &mut properties);
            if !(1..=32).contains(&properties.memory_type_count) {
                return None;
            }
            let device = Device::load_with(
                |name| resolve(logical, name.as_ptr()).map_or(std::ptr::null(), |f| f as *const _),
                logical,
            );
            if !state.is_multiple_of(8) || !crate::engine::writable(state + 0x420, 8) {
                return None;
            }
            let previous = ORIGINAL.load(Ordering::Acquire);
            if previous != 0 && previous != forward {
                return None;
            }
            ORIGINAL.store(forward, Ordering::Release);
            let owner = hooks::Device {
                renderer,
                state,
                logical: logical.as_raw(),
            };
            if !QUEUE.register(vec![owner.queue(forward, submitted as *const () as usize)]) {
                return None;
            }
            Some(Self {
                state,
                renderer,
                device,
                queue,
                family,
                properties,
            })
        }
    }
    fn identity(&self) -> hooks::Device {
        hooks::Device {
            renderer: self.renderer,
            state: self.state,
            logical: self.device.handle().as_raw(),
        }
    }
    fn current(&self) -> bool {
        unsafe {
            self.renderer == field::<usize>(at(build().vk.renderer), 0)
                && self.state == field::<usize>(self.renderer, 0x4278)
                && self.device.handle().as_raw() == field::<u64>(self.state, 0x3d0)
        }
    }
}
struct Queue {
    gpu: Arc<Gpu>,
    jobs: Vec<Job>,
    tracking: cloth::Tracking,
}
impl Queue {
    fn room(&self, bytes: u64) -> Option<u64> {
        let capacity = staging::room(self.jobs.iter().map(|job| job.allocated), bytes);
        #[cfg(feature = "fx-trace")]
        if capacity.is_none() {
            FULL.fetch_add(1, Ordering::Relaxed);
        }
        capacity
    }
}
struct Job {
    gpu: Arc<Gpu>,
    batch: Option<Batch>,
    resource: usize,
    manager: usize,
    pool: vk::CommandPool,
    buffer: vk::Buffer,
    memory: vk::DeviceMemory,
    fence: vk::Fence,
    command: vk::CommandBuffer,
    coherent: bool,
    status: Submission,
    allocated: u64,
    sizes: Vec<u64>,
    streams: Vec<cloth::Stream>,
}
impl Drop for Job {
    fn drop(&mut self) {
        if !self.status.disposable() || !self.gpu.current() {
            return;
        }
        unsafe {
            let d = &self.gpu.device;
            d.destroy_fence(self.fence, None);
            d.destroy_command_pool(self.pool, None);
            d.destroy_buffer(self.buffer, None);
            d.free_memory(self.memory, None);
            for stream in &mut self.streams {
                stream.release()
            }
            if field::<usize>(at(build().resources), 0) == self.manager {
                let methods = field::<usize>(self.resource, 0);
                let target = field::<usize>(methods, 7 * 8);
                if target == 0 {
                    return;
                }
                let release: unsafe extern "system" fn(usize, usize) -> bool = transmute(target);
                release(self.resource, self.manager);
            }
        }
    }
}
impl Job {
    fn live(&self) -> bool {
        self.batch
            .as_ref()
            .is_some_and(|b| Instant::now() < b.deadline && Arc::strong_count(&b.ticket) > 1)
    }
    unsafe fn new(gpu: Arc<Gpu>, resource: usize, batch: Batch, sizes: Vec<u64>) -> Option<Self> {
        unsafe {
            let manager = field::<usize>(at(build().resources), 0);
            let methods = field::<usize>(resource, 0);
            if manager == 0
                || methods.wrapping_sub(base()) >= build().strings as usize
                || !read(methods, 72)
            {
                return None;
            }
            let (available, retain) = (field::<usize>(methods, 64), field::<usize>(methods, 48));
            if available == 0 || retain == 0 || field::<usize>(methods, 56) == 0 {
                return None;
            }
            let available: unsafe extern "system" fn(usize) -> bool = transmute(available);
            let retain: unsafe extern "system" fn(usize, usize) -> bool = transmute(retain);
            if !available(resource) || !retain(resource, manager) {
                return None;
            }
            Some(Self {
                gpu,
                resource,
                manager,
                batch: Some(batch),
                pool: vk::CommandPool::null(),
                buffer: vk::Buffer::null(),
                memory: vk::DeviceMemory::null(),
                fence: vk::Fence::null(),
                command: vk::CommandBuffer::null(),
                coherent: false,
                status: Submission::Ready,
                allocated: 0,
                sizes,
                streams: vec![],
            })
        }
    }
    unsafe fn prepare(
        &mut self,
        sources: &[Source],
        size: u64,
        available: u64,
        wait: &mut Option<Wait>,
    ) -> Option<()> {
        unsafe {
            let d = &self.gpu.device;
            self.buffer = d
                .create_buffer(
                    &vk::BufferCreateInfo::default()
                        .size(size)
                        .usage(vk::BufferUsageFlags::TRANSFER_DST),
                    None,
                )
                .inspect_err(report)
                .ok()?;
            let req = d.get_buffer_memory_requirements(self.buffer);
            if !staging::fits(size, req.size, available) {
                if req.size > available && req.size <= super::STAGING as u64 {
                    *wait = Some(Wait::Vulkan(req.size));
                }
                #[cfg(feature = "fx-trace")]
                FULL.fetch_add(1, Ordering::Relaxed);
                return None;
            }
            self.allocated = req.size;
            let properties = &self.gpu.properties;
            let ty = (0..properties.memory_type_count).find(|&i| {
                req.memory_type_bits & (1 << i) != 0
                    && properties.memory_types[i as usize]
                        .property_flags
                        .contains(vk::MemoryPropertyFlags::HOST_VISIBLE)
            })?;
            self.coherent = properties.memory_types[ty as usize]
                .property_flags
                .contains(vk::MemoryPropertyFlags::HOST_COHERENT);
            self.memory = d
                .allocate_memory(
                    &vk::MemoryAllocateInfo::default()
                        .allocation_size(req.size)
                        .memory_type_index(ty),
                    None,
                )
                .inspect_err(report)
                .ok()?;
            d.bind_buffer_memory(self.buffer, self.memory, 0)
                .inspect_err(report)
                .ok()?;
            self.pool = d
                .create_command_pool(
                    &vk::CommandPoolCreateInfo::default()
                        .queue_family_index(self.gpu.family)
                        .flags(vk::CommandPoolCreateFlags::TRANSIENT),
                    None,
                )
                .inspect_err(report)
                .ok()?;
            self.command = *d
                .allocate_command_buffers(
                    &vk::CommandBufferAllocateInfo::default()
                        .command_pool(self.pool)
                        .command_buffer_count(1),
                )
                .inspect_err(report)
                .ok()?
                .first()?;
            let cmd = self.command;
            d.begin_command_buffer(
                cmd,
                &vk::CommandBufferBeginInfo::default()
                    .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
            )
            .inspect_err(report)
            .ok()?;
            let barrier = |src, dst, from, to| {
                d.cmd_pipeline_barrier(
                    cmd,
                    src,
                    dst,
                    vk::DependencyFlags::empty(),
                    &[vk::MemoryBarrier::default()
                        .src_access_mask(from)
                        .dst_access_mask(to)],
                    &[],
                    &[],
                )
            };
            barrier(
                vk::PipelineStageFlags::ALL_COMMANDS,
                vk::PipelineStageFlags::TRANSFER,
                vk::AccessFlags::MEMORY_WRITE,
                vk::AccessFlags::TRANSFER_READ,
            );
            let mut offset = 0;
            for source in sources {
                for (raw, n, flag) in source.buffers() {
                    let bytes = n as u64;
                    let buffer = if flag == 0 {
                        let stream = cloth::Stream::allocate(source, bytes)?;
                        let buffer = stream.buffer;
                        self.streams.push(stream);
                        buffer
                    } else {
                        vk::Buffer::from_raw(raw as u64)
                    };
                    d.cmd_copy_buffer(
                        cmd,
                        buffer,
                        self.buffer,
                        &[vk::BufferCopy::default().dst_offset(offset).size(bytes)],
                    );
                    offset += bytes.next_multiple_of(4);
                }
            }
            barrier(
                vk::PipelineStageFlags::TRANSFER,
                vk::PipelineStageFlags::HOST,
                vk::AccessFlags::TRANSFER_WRITE,
                vk::AccessFlags::HOST_READ,
            );
            d.end_command_buffer(cmd).inspect_err(report).ok()?;
            self.fence = d
                .create_fence(&vk::FenceCreateInfo::default(), None)
                .inspect_err(report)
                .ok()?;
            Some(())
        }
    }
    unsafe fn download(&mut self) {
        unsafe {
            let Some(mut batch) = completed(self.status, &mut self.batch, Instant::now()) else {
                return;
            };
            let d = &self.gpu.device;
            let Ok(data) = d
                .map_memory(self.memory, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty())
                .inspect_err(report)
            else {
                return;
            };
            if self.coherent
                || d.invalidate_mapped_memory_ranges(&[vk::MappedMemoryRange::default()
                    .memory(self.memory)
                    .size(vk::WHOLE_SIZE)])
                    .inspect_err(report)
                    .is_ok()
            {
                let mut offset = 0;
                for &size in &self.sizes {
                    batch.bytes.push(
                        std::slice::from_raw_parts(data.byte_add(offset).cast(), size as usize)
                            .to_vec(),
                    );
                    offset += size.next_multiple_of(4) as usize;
                }
                if !self.streams.is_empty() && Instant::now() < batch.deadline {
                    static RECEIPT: std::sync::Once = std::sync::Once::new();
                    RECEIPT.call_once(|| {
                        crate::log(format!(
                            "Geometry Vulkan cloth readback complete streams={} bytes={offset}",
                            self.streams.len()
                        ))
                    });
                }
                batch.finish();
            }
            d.unmap_memory(self.memory);
        }
    }
}
unsafe extern "system" fn submitted(
    queue: vk::Queue,
    count: u32,
    submits: *const vk::SubmitInfo2<'_>,
    fence: vk::Fence,
) -> vk::Result {
    unsafe {
        let forward: vk::PFN_vkQueueSubmit2 = transmute(ORIGINAL.load(Ordering::Acquire));
        let status = forward(queue, count, submits, fence);
        if !QUEUE.active() {
            return status;
        }
        if status != vk::Result::SUCCESS {
            report(&status);
            return status;
        }
        if !device_lost()
            && let Ok(mut lock) = RUNTIME.try_lock()
            && let Some(r) = lock
                .as_mut()
                .filter(|r| r.gpu.queue == queue && r.gpu.current())
        {
            for job in r.jobs.iter_mut().filter(|j| j.status == Submission::Ready) {
                if !job.live() || !cloth::submitted(&mut job.streams, count, submits) {
                    continue;
                }
                let commands = [job.command];
                let submit = vk::SubmitInfo::default().command_buffers(&commands);
                job.status = Submission::queued(
                    r.gpu
                        .device
                        .queue_submit(queue, &[submit], job.fence)
                        .inspect_err(report),
                );
                #[cfg(feature = "fx-trace")]
                if job.status == Submission::Pending
                    && let Some(batch) = &job.batch
                {
                    batch.submitted();
                }
                if device_lost() {
                    break;
                }
            }
        }
        status
    }
}
pub(super) fn available(bytes: u64) -> bool {
    !device_lost()
        && RUNTIME.try_lock().is_ok_and(|runtime| {
            runtime.as_ref().is_none_or(|r| {
                QUEUE.active()
                    && r.gpu.current()
                    && staging::room(r.jobs.iter().map(|job| job.allocated), bytes).is_some()
            })
        })
}
pub(super) fn submit(parts: &[Source], batch: Batch, resource: usize, wait: &mut Option<Wait>) {
    if device_lost() || parts.is_empty() || resource == 0 || Instant::now() >= batch.deadline {
        return;
    }
    static FIRST: std::sync::Once = std::sync::Once::new();
    FIRST.call_once(|| crate::log("Vulkan first geometry request"));
    let cloth = parts.iter().any(Source::cloth);
    let sizes: Vec<_> = parts
        .iter()
        .flat_map(Source::buffers)
        .map(|(_, n, _)| n as u64)
        .collect();
    let Some(size) = staging::aligned(&sizes) else {
        return;
    };
    let (gpu, available) = {
        let Ok(mut lock) = RUNTIME.try_lock() else {
            *wait = Some(Wait::Vulkan(size));
            return;
        };
        if lock.is_none() {
            let Some(gpu) = (unsafe { Gpu::open() }) else {
                return;
            };
            *lock = Some(Queue {
                gpu: Arc::new(gpu),
                jobs: Vec::with_capacity(super::JOBS),
                tracking: cloth::Tracking::default(),
            });
        }
        let Some(r) = lock.as_mut().filter(|r| QUEUE.active() && r.gpu.current()) else {
            return;
        };
        let Some(available) = r.room(size) else {
            *wait = Some(Wait::Vulkan(size));
            return;
        };
        if cloth && !r.tracking.start(&r.gpu) {
            return;
        }
        (r.gpu.clone(), available)
    };
    fragments::connected(&gpu);
    // Creating staging objects and retaining the game resource may trigger
    // renderer work. Keep those calls outside the recorder lock.
    let Some(mut job) = (unsafe { Job::new(gpu.clone(), resource, batch, sizes) }) else {
        return;
    };
    if unsafe { job.prepare(parts, size, available, wait) }.is_none()
        || !job.live()
        || device_lost()
    {
        return;
    }
    let copies: Vec<_> = parts
        .iter()
        .filter(|p| p.cloth())
        .zip(&job.streams)
        .map(|(part, stream)| (part.stream, stream.target()))
        .collect();
    {
        let Ok(mut lock) = RUNTIME.try_lock() else {
            *wait = Some(Wait::Vulkan(job.allocated));
            return;
        };
        let Some(r) = lock.as_mut().filter(|r| {
            Arc::ptr_eq(&gpu, &r.gpu) && r.gpu.current() && QUEUE.active() && !device_lost()
        }) else {
            return;
        };
        if r.room(job.allocated).is_none() {
            *wait = Some(Wait::Vulkan(job.allocated));
            return;
        }
        if !job.batch.as_ref().is_some_and(|b| b.admit(Instant::now())) {
            return;
        }
        r.jobs.push(job);
    }
    if cloth {
        // Publish the exact destination handles before StoreCloth. The game
        // can record the copy synchronously. A rejected or missing copy
        // cannot satisfy this job's stream set and expires at its deadline.
        let store: unsafe extern "system" fn(usize, usize) -> u8 =
            unsafe { transmute(at(build().vk.store_cloth)) };
        for (src, dst) in copies {
            if unsafe { store(src, dst) } == 0 {
                break;
            }
        }
    }
}

fn completed(status: Submission, batch: &mut Option<Batch>, now: Instant) -> Option<Batch> {
    if status != Submission::Complete {
        return None;
    }
    batch.take().filter(|b| b.after_transfer(now))
}

fn defer(status: Submission, live: bool, available: &mut usize) -> bool {
    if status != Submission::Complete || !live {
        return false;
    }
    if *available == 0 {
        return true;
    }
    *available -= 1;
    false
}

pub(super) fn pump() {
    let Ok(mut lock) = RUNTIME.try_lock() else {
        return;
    };
    let Some(r) = lock.as_mut() else { return };
    if !r.gpu.current() {
        // The device was replaced. Addresses on the old device may already
        // be stale, so never restore them through the replacement renderer.
        r.tracking.stop(false);
        if QUEUE.retire() {
            *lock = None;
        }
        return;
    }
    let mut done = Vec::new();
    // The ECS pump is this renderer's sole producer. Keep excess completed
    // reads on the bounded staging queue until the decoder can accept them.
    let mut available = super::SURFACES.available();
    let mut i = 0;
    while i < r.jobs.len() {
        let job = &mut r.jobs[i];
        let active = job.status == Submission::Ready && QUEUE.active() && job.live();
        job.status = job.status.advance(device_lost(), active, || {
            unsafe { r.gpu.device.get_fence_status(job.fence) }.inspect_err(report)
        });
        match job.status {
            Submission::Complete if defer(job.status, job.live(), &mut available) => i += 1,
            Submission::Complete | Submission::Rejected => done.push(r.jobs.swap_remove(i)),
            Submission::Uncertain => {
                // Stop delivery but keep the native allocation pinned. No
                // fence has proved this submission's resources are idle.
                job.batch = None;
                i += 1;
            }
            Submission::Ready | Submission::Pending => i += 1,
        }
    }
    if !r.jobs.is_empty()
        && !r
            .jobs
            .iter()
            .any(|j| j.status == Submission::Ready && !j.streams.is_empty())
    {
        r.tracking.stop(true)
    }
    if device_lost() && !r.jobs.is_empty() && QUEUE.active() {
        r.tracking.stop(false);
        QUEUE.retire();
    }
    if r.jobs.is_empty() {
        r.tracking.stop(false);
        if QUEUE.retire() {
            *lock = None;
        }
    }
    drop(lock);
    // Neither mapping/copying nor releasing game resources holds up the
    // recorder. The decode worker accepts only the batch's immutable bytes.
    for mut job in done {
        if !device_lost() && job.status == Submission::Complete && job.gpu.current() {
            unsafe { job.download() }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_signalled_fence_can_report_a_late_transfer() {
        let deadline = Instant::now();
        let batch = Batch::new(&[], Default::default(), deadline);
        let ticket = batch.ticket.clone();
        let mut batch = Some(batch);
        let queued = Submission::queued(Ok(()));
        for state in [
            Submission::Ready,
            Submission::Rejected,
            queued.advance(false, false, || Ok(false)),
            queued.advance(true, false, || unreachable!()),
        ] {
            assert!(completed(state, &mut batch, deadline).is_none());
            assert!(batch.is_some());
            assert!(ticket.result.get().is_none());
        }
        let done = queued.advance(false, false, || Ok(true));
        assert!(completed(done, &mut batch, deadline).is_none());
        assert!(batch.is_none());
        assert!(ticket.can_recover());
        assert!(ticket.get().is_none());
        let fresh = Batch::new(&[], Default::default(), deadline);
        let other = fresh.ticket.clone();
        let early = deadline - std::time::Duration::from_millis(1);
        assert!(completed(done, &mut Some(fresh), early).is_some());
        assert!(other.result.get().is_none());
    }

    #[test]
    fn only_completed_current_transfers_reserve_decoder_capacity() {
        let mut slots = 1;
        for state in [
            Submission::Pending,
            Submission::Uncertain,
            Submission::Rejected,
        ] {
            assert!(!defer(state, true, &mut slots));
        }
        assert!(!defer(Submission::Complete, false, &mut slots));
        assert_eq!(slots, 1);
        assert!(!defer(Submission::Complete, true, &mut slots));
        assert_eq!(slots, 0);
        assert!(defer(Submission::Complete, true, &mut slots));
        assert!(!defer(Submission::Complete, false, &mut slots));
        slots = 1;
        assert!(!defer(Submission::Complete, true, &mut slots));
    }
    #[cfg(feature = "fx-trace")]
    #[test]
    fn a_busy_queue_is_unknown_in_the_shutdown_snapshot() {
        let queue = Mutex::new(None);
        assert_eq!(usage(&queue), Some(Usage::default()));
        let _held = queue.lock().unwrap();
        assert_eq!(usage(&queue), None);
    }

    #[test]
    fn only_device_loss_stops_work_and_reports_once() {
        let lost = std::sync::atomic::AtomicBool::new(false);
        assert!(!lost_once(&lost, vk::Result::NOT_READY));
        assert!(!lost_once(&lost, vk::Result::ERROR_OUT_OF_DEVICE_MEMORY));
        assert!(lost_once(&lost, vk::Result::ERROR_DEVICE_LOST));
        assert!(!lost_once(&lost, vk::Result::ERROR_DEVICE_LOST));
        assert!(!lost_once(&lost, vk::Result::SUCCESS));
        assert!(lost.load(Ordering::Acquire));
    }
}
