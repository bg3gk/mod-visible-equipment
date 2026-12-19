//! Freestanding Windows x64 Rust leaves. The slot can immediately follow the
//! compiled function at any byte alignment. No frame may hide the caller.
#![no_std]

#[repr(C, packed)]
struct Slot<T>(T);

macro_rules! forward {
    ($abi:literal, $name:ident, $slot:ident, ($($arg:ident: $ty:ty),*) $(-> $result:ty)?) => {
        unsafe extern $abi {
            static $slot: Slot<unsafe extern $abi fn($($ty),*) $(-> $result)?>;
        }

        /// # Safety
        /// The slot must hold a permanent callback with the declared ABI.
        #[unsafe(no_mangle)]
        pub unsafe extern $abi fn $name($($arg: $ty),*) $(-> $result)? {
            unsafe { ($slot.0)($($arg),*) }
        }
    }
}
forward!("system", prepare, PREPARE, (state: usize));
forward!("system", draw, DRAW, (model: usize, buffer: usize));
forward!("system", batch, BATCH, (model: usize, buffer: usize, count: u32));
forward!("C", update, UPDATE, (predicate: usize));
forward!("C", notify, NOTIFY, (queue: usize, item: usize, symbol: usize));
forward!("C", consume, CONSUME, (this: usize, input: usize) -> usize);
