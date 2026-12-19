//! Noesis 3.1.6 uses the same synchronous stream reader on DX11 and Vulkan.
//! The parser borrows this object and closes it before returning.
use std::{marker::PhantomData, mem::offset_of};

#[repr(C)]
struct Vtable {
    reserved: [usize; 5],
    seek: unsafe extern "C" fn(*mut Stream<'_>, u32),
    position: unsafe extern "C" fn(*const Stream<'_>) -> u32,
    length: unsafe extern "C" fn(*const Stream<'_>) -> u32,
    read: unsafe extern "C" fn(*mut Stream<'_>, *mut u8, u32) -> u32,
    close: unsafe extern "C" fn(*mut Stream<'_>),
}

#[repr(C)]
pub(super) struct Stream<'a> {
    table: &'static Vtable,
    references: i32,
    cursor: u32,
    data: *const u8,
    length: u32,
    closed: u8,
    bytes: PhantomData<&'a [u8]>,
}
const _: () = {
    assert!(offset_of!(Vtable, read) == 0x40);
    assert!(offset_of!(Vtable, close) == 0x48);
    assert!(offset_of!(Stream<'static>, references) == 8);
};
impl<'a> Stream<'a> {
    pub fn new(bytes: &'a str) -> Option<Self> {
        if bytes.is_empty() || bytes.len() > 65536 {
            return None;
        }
        Some(Self {
            table: &TABLE,
            references: 1,
            cursor: 0,
            data: bytes.as_ptr(),
            length: bytes.len() as u32,
            closed: 0,
            bytes: PhantomData,
        })
    }
    pub fn is_closed(&self) -> bool {
        self.closed != 0
    }
}
unsafe extern "C" fn seek(ptr: *mut Stream<'_>, n: u32) {
    unsafe {
        (*ptr).cursor = n.min((*ptr).length);
    }
}
unsafe extern "C" fn position(ptr: *const Stream<'_>) -> u32 {
    unsafe { (*ptr).cursor }
}
unsafe extern "C" fn length(ptr: *const Stream<'_>) -> u32 {
    unsafe { (*ptr).length }
}
unsafe extern "C" fn close(ptr: *mut Stream<'_>) {
    unsafe {
        (*ptr).closed = 1;
    }
}
unsafe extern "C" fn read(ptr: *mut Stream<'_>, out: *mut u8, n: u32) -> u32 {
    let s = unsafe { &mut *ptr };
    if s.is_closed() || out.is_null() {
        return 0;
    }
    let count = n.min(s.length.saturating_sub(s.cursor));
    if count != 0 {
        unsafe {
            std::ptr::copy_nonoverlapping(s.data.add(s.cursor as usize), out, count as usize);
        }
        s.cursor += count;
    }
    count
}
static TABLE: Vtable = Vtable {
    reserved: [0; 5],
    seek,
    position,
    length,
    read,
    close,
};

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parser_may_seek_and_close() {
        let mut s = Stream::new("Panel").unwrap();
        let mut out = [0u8; 8];
        unsafe {
            seek(&mut s, u32::MAX);
            assert_eq!(position(&s), 5);
            seek(&mut s, 1);
            assert_eq!(read(&mut s, out.as_mut_ptr(), 8), 4);
            assert_eq!(&out[..4], b"anel");
            close(&mut s);
            seek(&mut s, 0);
            assert_eq!(read(&mut s, out.as_mut_ptr(), 2), 0);
        }
    }
}
