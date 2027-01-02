//! The exports of the module. A pointer and a length are all that crosses.
#![allow(unsafe_code)]

use std::alloc::Layout;
use std::cell::RefCell;

use crate::{ABI_VERSION, Engine, MAX_INPUT_BYTES};

thread_local! {
    static STATE: RefCell<(Engine, Vec<u8>)> = RefCell::default();
}

#[unsafe(no_mangle)]
pub extern "C" fn biatec_abi_version() -> u32 {
    ABI_VERSION
}

/// Memory for an input. Null if `len` is 0, above the limit, or there is no
/// memory left.
#[unsafe(no_mangle)]
pub extern "C" fn biatec_alloc(len: usize) -> *mut u8 {
    match Layout::array::<u8>(len) {
        // SAFETY: the size is not zero.
        Ok(layout) if len > 0 && len <= MAX_INPUT_BYTES => unsafe { std::alloc::alloc(layout) },
        _ => std::ptr::null_mut(),
    }
}

/// # Safety
/// `ptr` is from `biatec_alloc(len)` and was not freed, or is null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn biatec_free(ptr: *mut u8, len: usize) {
    if let Ok(layout) = Layout::array::<u8>(len)
        && !ptr.is_null()
        && len > 0
    {
        // SAFETY: as the caller promises, allocated with this layout.
        unsafe { std::alloc::dealloc(ptr, layout) }
    }
}

/// A length above the limit is read as no input: `biatec_alloc` gives no such memory.
///
/// # Safety
/// `ptr` points to `len` bytes that the host wrote, or `len` is 0 or above the limit.
unsafe fn input<'a>(ptr: *const u8, len: usize) -> &'a [u8] {
    if ptr.is_null() || len == 0 || len > MAX_INPUT_BYTES {
        return &[];
    }
    // SAFETY: as the caller promises.
    unsafe { std::slice::from_raw_parts(ptr, len) }
}

/// Keeps the answer until the next call, and gives its place: the address in
/// the upper half, the length in the lower.
fn answer(call: impl FnOnce(&mut Engine) -> Vec<u8>) -> u64 {
    STATE.with_borrow_mut(|(engine, out)| {
        // The answer before is freed first, so that it is not held twice.
        *out = Vec::new();
        *out = call(engine);
        ((out.as_ptr() as u64) << 32) | out.len() as u64
    })
}

/// # Safety
/// `ptr` points to `len` bytes, or `len` is 0.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn biatec_load(ptr: *const u8, len: usize) -> u64 {
    // SAFETY: as the caller promises; not kept after the call.
    let definition = unsafe { input(ptr, len) };
    answer(|engine| engine.load(definition))
}

/// # Safety
/// `ptr` points to `len` bytes, or `len` is 0.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn biatec_evaluate(ptr: *const u8, len: usize) -> u64 {
    // SAFETY: as the caller promises; not kept after the call.
    let request = unsafe { input(ptr, len) };
    answer(|engine| engine.evaluate(request))
}
