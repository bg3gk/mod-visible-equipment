//! Per-command-buffer vertex storage. The verified engine path resets
//! the corresponding command pool before re-recording it in a new serial.
//! Keep the storage alive for the life of the same Vulkan device.
use super::{Arc, Gpu, Handle, Mutex, field, staging, vk};

const CAPACITY: usize = 512 * 1024;
const MAX_PAGES: usize = 32;
const MAX_BYTES: u64 = (MAX_PAGES * CAPACITY) as u64;

fn available(used: impl ExactSizeIterator<Item = u64>) -> Option<u64> {
    staging::remaining(used, CAPACITY as u64, MAX_PAGES, MAX_BYTES)
}

struct Page {
    command: vk::CommandBuffer,
    slot: usize,
    serial: u32,
    used: usize,
    buffer: vk::Buffer,
    memory: vk::DeviceMemory,
    address: usize,
    allocated: u64,
}
impl Page {
    unsafe fn allocate(
        gpu: &Gpu,
        command: vk::CommandBuffer,
        slot: usize,
        serial: u32,
        available: u64,
    ) -> Option<Self> {
        unsafe {
            let d = &gpu.device;
            let buffer = d
                .create_buffer(
                    &vk::BufferCreateInfo::default()
                        .size(CAPACITY as u64)
                        .usage(vk::BufferUsageFlags::VERTEX_BUFFER),
                    None,
                )
                .inspect_err(super::report)
                .ok()?;
            let req = d.get_buffer_memory_requirements(buffer);
            if !staging::fits(CAPACITY as u64, req.size, available) {
                d.destroy_buffer(buffer, None);
                return None;
            }
            let ty = (0..gpu.properties.memory_type_count).find(|&i| {
                req.memory_type_bits & (1 << i) != 0
                    && gpu.properties.memory_types[i as usize]
                        .property_flags
                        .contains(
                            vk::MemoryPropertyFlags::HOST_VISIBLE
                                | vk::MemoryPropertyFlags::HOST_COHERENT,
                        )
            });
            let mut memory = vk::DeviceMemory::null();
            let result = ty.and_then(|kind| {
                memory = d
                    .allocate_memory(
                        &vk::MemoryAllocateInfo::default()
                            .allocation_size(req.size)
                            .memory_type_index(kind),
                        None,
                    )
                    .inspect_err(super::report)
                    .ok()?;
                d.bind_buffer_memory(buffer, memory, 0)
                    .inspect_err(super::report)
                    .ok()?;
                let address = d
                    .map_memory(memory, 0, req.size, vk::MemoryMapFlags::empty())
                    .inspect_err(super::report)
                    .ok()? as usize;
                Some(Self {
                    command,
                    slot,
                    serial,
                    used: 0,
                    buffer,
                    memory,
                    address,
                    allocated: req.size,
                })
            });
            if result.is_none() {
                d.destroy_buffer(buffer, None);
                if !memory.is_null() {
                    d.free_memory(memory, None)
                }
            }
            result
        }
    }
    fn reserve(&mut self, serial: u32, bytes: &[u8]) -> Option<(vk::Buffer, u64)> {
        if serial != self.serial {
            self.serial = serial;
            self.used = 0;
        }
        let offset = self.used.next_multiple_of(16);
        if bytes.len() > CAPACITY - offset || self.memory.is_null() {
            return None;
        }
        unsafe {
            std::ptr::copy_nonoverlapping(
                bytes.as_ptr(),
                (self.address + offset) as *mut u8,
                bytes.len(),
            )
        };
        self.used = offset + bytes.len();
        Some((self.buffer, offset as u64))
    }
}
struct State {
    gpu: Arc<Gpu>,
    pages: Vec<Page>,
}
static STATE: Mutex<Option<State>> = Mutex::new(None);
#[cfg(feature = "fx-trace")]
pub(super) fn usage() -> Option<(usize, u64)> {
    Some(STATE.try_lock().ok()?.as_ref().map_or((0, 0), |s| {
        (s.pages.len(), s.pages.iter().map(|p| p.allocated).sum())
    }))
}

pub(super) fn connected(gpu: &Arc<Gpu>) {
    if let Ok(mut lock) = STATE.try_lock()
        && lock.as_ref().is_none_or(|a| !a.gpu.current())
    {
        *lock = Some(State {
            gpu: gpu.clone(),
            pages: Vec::new(),
        });
    }
}

pub(crate) fn draw_part(
    buffer: usize,
    vertex: usize,
    position: usize,
    data: &[u8],
    count: u32,
    uv_offset: u32,
) -> bool {
    if super::device_lost()
        || data.is_empty()
        || data.len() > CAPACITY
        || uv_offset as usize >= data.len()
        || count == 0
        || !count.is_multiple_of(3)
    {
        return false;
    }
    // Parallel material passes can reserve different command-buffer pages
    // at the same time. Serialize the reservation only, not draw recording.
    let mut lock = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(state) = lock.as_mut().filter(|s| s.gpu.current()) else {
        return false;
    };
    unsafe {
        if field::<usize>(buffer, 8) != state.gpu.state
            || field::<u8>(buffer, 0x8f4) == 0
            || field::<usize>(buffer, 0xad0) != vertex
            || field::<u32>(buffer, 0xb10) != 0
            || (position != 0
                && (field::<usize>(buffer, 0xad8) != position || field::<u32>(buffer, 0xb14) != 0))
        {
            return false;
        }
        let serial = field::<u32>(buffer, 0xac0);
        let slot = field::<usize>(buffer, 0x38);
        let command = vk::CommandBuffer::from_raw(field::<u64>(slot, 0));
        if command.is_null() {
            return false;
        }
        let page = if let Some(p) = state.pages.iter_mut().find(|p| p.command == command) {
            if p.slot != slot {
                return false;
            }
            p
        } else {
            let Some(free) = available(state.pages.iter().map(|p| p.allocated)) else {
                return false;
            };
            let Some(p) = Page::allocate(&state.gpu, command, slot, serial, free) else {
                return false;
            };
            state.pages.push(p);
            state.pages.last_mut().unwrap()
        };
        let Some((generated, offset)) = page.reserve(serial, data) else {
            return false;
        };
        let gpu = state.gpu.clone();
        drop(lock);
        let d = &gpu.device;
        let n = if position == 0 { 1 } else { 2 };
        let native = [vertex, position].map(|p| vk::Buffer::from_raw(p as u64));
        let offsets = [offset + u64::from(uv_offset), offset];
        d.cmd_bind_vertex_buffers(command, 0, &[generated; 2][..n], &offsets[..n]);
        d.cmd_draw(command, count, 1, 0, 0);
        d.cmd_bind_vertex_buffers(command, 0, &native[..n], &[0; 2][..n]);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn driver_padding_can_exhaust_the_pool_before_the_last_page() {
        let page = CAPACITY as u64;
        let free = available([page; MAX_PAGES - 1].into_iter()).unwrap();
        assert_eq!(free, page);
        assert!(staging::fits(page, page, free));
        assert!(!staging::fits(page, page + 256, free));
        assert_eq!(available([page; MAX_PAGES].into_iter()), None);
        assert_eq!(available([page + 256; MAX_PAGES - 1].into_iter()), None);
        assert_eq!(available([u64::MAX].into_iter()), None);
    }

    #[test]
    fn pages_append_in_one_recording_and_start_over_at_the_next_serial() {
        let mut bytes = vec![0u8; CAPACITY];
        let mut page = Page {
            command: vk::CommandBuffer::from_raw(1),
            slot: 2,
            serial: 3,
            used: 0,
            buffer: vk::Buffer::from_raw(4),
            memory: vk::DeviceMemory::from_raw(5),
            address: bytes.as_mut_ptr() as usize,
            allocated: CAPACITY as u64,
        };
        assert_eq!(page.reserve(3, &[1; 3]).unwrap().1, 0);
        assert_eq!(page.reserve(3, &[2; 3]).unwrap().1, 16);
        assert_eq!(page.reserve(3, &vec![7; CAPACITY]), None);
        assert_eq!(bytes[0], 1);
        assert_eq!(bytes[16], 2);
        assert_eq!(page.reserve(4, &vec![8; CAPACITY]).unwrap().1, 0);
        assert_eq!(page.reserve(4, &[9]), None);
        assert!(bytes.iter().all(|&b| b == 8));
    }
}
