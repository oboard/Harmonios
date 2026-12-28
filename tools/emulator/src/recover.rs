//! Recovering control after a trap the harness cannot answer.
//!
//! Each guest thread (main + dynamic workers) keeps its own `sigjmp_buf` in
//! thread-local storage so a fault or unhandled trap on a worker thread unwinds
//! cleanly on that thread instead of jumping to the main thread's stack.
//!
//! IMPORTANT: `sigsetjmp` must be called directly in the stack frame that
//! invokes guest code (never inside a wrapper function that returns), so we
//! expose `sigsetjmp`, `buffer_ptr`, and `set_armed` directly.

use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering};

/// `sigjmp_buf` on Darwin arm64 is `int[49]` (196 bytes) with 4-byte alignment.
/// It is over-sized here so a future header change cannot silently overflow it.
#[repr(C, align(16))]
pub struct JumpBuffer(pub [u8; 256]);

extern "C" {
    pub fn sigsetjmp(buffer: *mut JumpBuffer, save_mask: i32) -> i32;
    pub fn siglongjmp(buffer: *mut JumpBuffer, value: i32) -> !;
}

thread_local! {
    static BUFFER: Cell<JumpBuffer> = const { Cell::new(JumpBuffer([0; 256])) };
    static ARMED: Cell<bool> = const { Cell::new(false) };
}

static JUMPED_PC: AtomicU64 = AtomicU64::new(0);

/// Return the current thread's `sigjmp_buf` pointer.
pub fn buffer_ptr() -> *mut JumpBuffer {
    BUFFER.with(|cell| cell.as_ptr())
}

/// Mark whether the current thread's `sigjmp_buf` is armed.
pub fn set_armed(armed: bool) {
    ARMED.with(|a| a.set(armed));
}

/// Leave the signal handler and resume at the current thread's recovery point.
/// Never returns.
///
/// # Safety
/// Only valid from a signal handler while a `sigsetjmp` frame is live on the
/// current thread's stack.
pub unsafe fn escape(pc: u64) -> ! {
    JUMPED_PC.store(pc, Ordering::Release);
    if !ARMED.with(|a| a.get()) {
        std::process::abort();
    }
    let ptr = BUFFER.with(|cell| cell.as_ptr());
    unsafe { siglongjmp(ptr, 1) }
}

pub fn jumped_pc() -> u64 {
    JUMPED_PC.load(Ordering::Acquire)
}
