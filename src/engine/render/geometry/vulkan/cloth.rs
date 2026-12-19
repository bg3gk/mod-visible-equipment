//! Simulated positions reside in transient renderer streams. The visual
//! resource only owns the static model. Ask BG3 to copy the live stream into
//! a private renderer allocation, then wait until the recorder carrying that
//! precise copy has reached the game's graphics queue.

use super::{Gpu, RUNTIME, Source};
use crate::engine::{
    at, build, field,
    hooks::{CLOTH, QUEUE, Recorder},
};
use ash::{vk, vk::Handle};
use std::mem::transmute;
use std::sync::atomic::{AtomicUsize, Ordering};
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_PRIVATE, MEMORY_BASIC_INFORMATION, PAGE_READWRITE, VirtualQuery,
};

static BEGIN: AtomicUsize = AtomicUsize::new(0);
static COPY: AtomicUsize = AtomicUsize::new(0);
static EXECUTE: AtomicUsize = AtomicUsize::new(0);
// If a reset races the client lock, conservatively invalidate all earlier
// unsubmitted observations. A lost copy is preferable to a stale association.
static RESET: AtomicUsize = AtomicUsize::new(0);

#[derive(Default)]
pub(super) struct Stream {
    source: vk::Buffer,
    target: usize,
    pub buffer: vk::Buffer,
    bytes: u64,
    command: vk::CommandBuffer,
    primary: vk::CommandBuffer,
    epoch: usize,
    matched: bool,
}

impl Stream {
    pub unsafe fn allocate(source: &Source, bytes: u64) -> Option<Self> {
        let size = u32::try_from(bytes).ok()?;
        if source.stream == 0
            || size == 0
            || source.v == 0
            || unsafe { field::<usize>(source.stream, 0) } != source.v
            || unsafe { field::<u32>(source.stream, 0x1c) } != size
        {
            return None;
        }
        let make: unsafe extern "system" fn(u32, u8, u8, usize) -> usize =
            unsafe { transmute(at(build().vk.allocate_stream)) };
        let target = unsafe { make(size, 1, 0, 0) };
        if target == 0 {
            return None;
        }
        let buffer = vk::Buffer::from_raw(unsafe { field::<u64>(target, 0) });
        let mut stream = Self {
            target,
            source: vk::Buffer::from_raw(source.v as u64),
            buffer,
            bytes,
            ..Default::default()
        };
        if buffer.is_null()
            || buffer == stream.source
            || unsafe { field::<u32>(target, 0x1c) } != size
        {
            unsafe { stream.release() };
            return None;
        }
        Some(stream)
    }

    pub fn target(&self) -> usize {
        self.target
    }

    pub unsafe fn release(&mut self) {
        if self.target == 0 {
            return;
        }
        // BG3 defers destruction until its own renderer queue releases the
        // stream. Never destroy the underlying VkBuffer through the mod.
        let release: unsafe extern "system" fn(*mut usize) =
            unsafe { transmute(at(build().vk.release_stream)) };
        unsafe { release(&mut self.target) };
        self.target = 0;
    }

    fn reset(&mut self, command: vk::CommandBuffer) {
        if self.command == command {
            self.command = vk::CommandBuffer::null();
            self.primary = vk::CommandBuffer::null();
        } else if self.primary == command {
            self.primary = vk::CommandBuffer::null()
        }
    }
    fn copy(
        &mut self,
        command: vk::CommandBuffer,
        source: vk::Buffer,
        target: vk::Buffer,
        region: &vk::BufferCopy,
    ) {
        if self.source == source
            && self.buffer == target
            && self.bytes == region.size
            && region.src_offset == 0
            && region.dst_offset == 0
            && !command.is_null()
        {
            self.command = command;
            self.primary = vk::CommandBuffer::null();
            self.epoch = RESET.load(Ordering::Acquire);
        }
    }
    fn execute(&mut self, primary: vk::CommandBuffer, children: &[vk::CommandBuffer]) {
        if !self.command.is_null() && children.contains(&self.command) {
            self.primary = primary
        }
    }
    fn submit(&mut self, command: vk::CommandBuffer) {
        if !self.command.is_null()
            && !command.is_null()
            && self.epoch == RESET.load(Ordering::Acquire)
            && (self.command == command || self.primary == command)
        {
            self.matched = true
        }
    }
}

/// A multi-part garment can arrive across several primary submissions.
pub(super) unsafe fn submitted(
    streams: &mut [Stream],
    count: u32,
    infos: *const vk::SubmitInfo2<'_>,
) -> bool {
    if streams.is_empty() {
        return true;
    }
    let Some(infos) = (unsafe { commands(infos, count) }) else {
        return false;
    };
    for info in infos {
        let Some(list) =
            (unsafe { commands(info.p_command_buffer_infos, info.command_buffer_info_count) })
        else {
            continue;
        };
        for item in list {
            for stream in streams.iter_mut().filter(|s| !s.matched) {
                stream.submit(item.command_buffer)
            }
        }
    }
    streams.iter().all(|s| s.matched)
}
unsafe fn commands<'a, T>(ptr: *const T, count: u32) -> Option<&'a [T]> {
    if ptr.is_null() || !ptr.is_aligned() || !(1..=4096).contains(&count) {
        return None;
    }
    Some(unsafe { std::slice::from_raw_parts(ptr, count as usize) })
}

fn observe(reset: bool, mut visit: impl FnMut(&mut Stream)) {
    if !CLOTH.active() || !QUEUE.active() {
        return;
    }
    let Ok(mut lock) = RUNTIME.try_lock() else {
        if reset {
            RESET.fetch_add(1, Ordering::AcqRel);
        }
        return;
    };
    let Some(queue) = lock.as_mut() else { return };
    for job in queue
        .jobs
        .iter_mut()
        .filter(|j| j.status == super::Submission::Ready)
    {
        for stream in job.streams.iter_mut().filter(|s| !s.matched) {
            visit(stream)
        }
    }
}

unsafe extern "system" fn begin(
    cmd: vk::CommandBuffer,
    info: *const vk::CommandBufferBeginInfo<'_>,
) -> vk::Result {
    let forward: vk::PFN_vkBeginCommandBuffer = unsafe { transmute(BEGIN.load(Ordering::Acquire)) };
    let status = unsafe { forward(cmd, info) };
    if status == vk::Result::SUCCESS {
        observe(true, |s| s.reset(cmd))
    }
    status
}
unsafe extern "system" fn execute(
    cmd: vk::CommandBuffer,
    count: u32,
    children: *const vk::CommandBuffer,
) {
    let forward: vk::PFN_vkCmdExecuteCommands =
        unsafe { transmute(EXECUTE.load(Ordering::Acquire)) };
    unsafe { forward(cmd, count, children) };
    if let Some(list) = unsafe { commands(children, count) } {
        observe(false, |s| s.execute(cmd, list))
    }
}
unsafe extern "system" fn copy(
    cmd: vk::CommandBuffer,
    src: vk::Buffer,
    dst: vk::Buffer,
    count: u32,
    regions: *const vk::BufferCopy,
) {
    let forward: vk::PFN_vkCmdCopyBuffer = unsafe { transmute(COPY.load(Ordering::Acquire)) };
    unsafe { forward(cmd, src, dst, count, regions) };
    if count == 1
        && let Some(region) = unsafe { regions.as_ref() }
    {
        observe(false, |s| s.copy(cmd, src, dst, region))
    }
}

// The two BG3 recorders cache their dispatch independently of vkDevice.
// Only compare/exchange known pointers in their private arrays. Peers,
// presentation overlays and dispatch tables outside this game are untouched.
#[derive(Default)]
pub(super) struct Tracking {
    registered: bool,
}
impl Tracking {
    pub fn start(&mut self, gpu: &Gpu) -> bool {
        if self.registered {
            return CLOTH.active();
        }
        let table = gpu.device.fp_v1_0();
        for (slot, proc) in [
            (&BEGIN, table.begin_command_buffer as usize),
            (&COPY, table.cmd_copy_buffer as usize),
            (&EXECUTE, table.cmd_execute_commands as usize),
        ] {
            if let Err(prev) = slot.compare_exchange(0, proc, Ordering::AcqRel, Ordering::Acquire)
                && prev != proc
            {
                return false;
            }
        }
        let mut points = Vec::new();
        let mut previous = None;
        for (bank, offset) in [0, 0x2100].into_iter().enumerate() {
            let owner = gpu.renderer + offset;
            unsafe {
                if field::<usize>(owner, 8) != gpu.state {
                    continue;
                }
                let storage = field::<usize>(owner, 0x28);
                let count = field::<u32>(owner, 0x34);
                if storage == 0 || !(1..=8).contains(&count) || count > field::<u32>(owner, 0x30) {
                    continue;
                }
                // One ownership check per contiguous game recorder array.
                // Querying an entire arena at every slot is prohibitively slow.
                let mut m = MEMORY_BASIC_INFORMATION::default();
                if VirtualQuery(storage as _, &mut m, size_of_val(&m)) == 0
                    || m.State != MEM_COMMIT
                    || m.Type != MEM_PRIVATE
                    || m.Protect != PAGE_READWRITE
                    || storage.saturating_add(count as usize * 0x198)
                        > (m.BaseAddress as usize).saturating_add(m.RegionSize)
                {
                    continue;
                }
                if previous == Some(storage) {
                    continue;
                }
                previous = Some(storage);
                for index in 0..count as usize {
                    let row = Recorder {
                        bank,
                        storage,
                        index,
                    };
                    for (alias, offset, original, callback) in [
                        (
                            "renderer.vulkan.begin",
                            8,
                            BEGIN.load(Ordering::Acquire),
                            begin as *const () as usize,
                        ),
                        (
                            "renderer.vulkan.copy",
                            0xb8,
                            COPY.load(Ordering::Acquire),
                            copy as *const () as usize,
                        ),
                        (
                            "renderer.vulkan.execute",
                            0x178,
                            EXECUTE.load(Ordering::Acquire),
                            execute as *const () as usize,
                        ),
                    ] {
                        points.push(
                            gpu.identity()
                                .recorder(row, alias, offset, original, callback),
                        );
                    }
                }
            }
        }
        self.registered = CLOTH.register(points);
        self.registered
    }
    pub fn stop(&mut self, separate: bool) {
        if !self.registered {
            return;
        }
        if !separate || CLOTH.retire() {
            self.registered = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn stream(n: u64) -> Stream {
        Stream {
            source: vk::Buffer::from_raw(n + 4),
            buffer: vk::Buffer::from_raw(n + 5),
            bytes: 120,
            ..Default::default()
        }
    }
    fn copied(s: &mut Stream, cmd: vk::CommandBuffer) {
        s.copy(
            cmd,
            s.source,
            s.buffer,
            &vk::BufferCopy::default().size(120),
        )
    }
    fn send(streams: &mut [Stream], cmd: vk::CommandBuffer) -> bool {
        let parts = [vk::CommandBufferSubmitInfo::default().command_buffer(cmd)];
        let info = vk::SubmitInfo2::default().command_buffer_infos(&parts);
        unsafe { submitted(streams, 1, &info) }
    }
    #[test]
    fn exact_copy_and_secondary_submission() {
        let mut streams = [stream(1), stream(3)];
        let command = vk::CommandBuffer::from_raw(1);
        let primary = vk::CommandBuffer::from_raw(2);
        let other = vk::CommandBuffer::from_raw(3);
        copied(&mut streams[0], command);
        streams[0].execute(primary, &[other]);
        assert!(!send(&mut streams, primary));
        assert!(!streams[0].matched);
        streams[0].execute(primary, &[command]);
        assert!(!send(&mut streams, primary));
        assert!(streams[0].matched);
        copied(&mut streams[1], other);
        assert!(send(&mut streams, other));
    }
    #[test]
    fn reset_or_foreign_copy_does_not_authorise_read() {
        let mut s = [stream(1)];
        let cmd = vk::CommandBuffer::from_raw(1);
        let src = s[0].source;
        let dst = s[0].buffer;
        for region in [
            vk::BufferCopy::default().size(119),
            vk::BufferCopy::default().size(120).dst_offset(4),
        ] {
            s[0].copy(cmd, src, dst, &region);
            assert!(!send(&mut s, cmd));
        }
        s[0].copy(cmd, dst, src, &vk::BufferCopy::default().size(120));
        assert!(!send(&mut s, cmd));
        copied(&mut s[0], cmd);
        s[0].reset(cmd);
        assert!(!send(&mut s, cmd));
        copied(&mut s[0], cmd);
        s[0].epoch = s[0].epoch.wrapping_sub(1);
        assert!(!send(&mut s, cmd));
        assert!(!unsafe { submitted(&mut s, 5000, std::ptr::null()) });
    }
}
