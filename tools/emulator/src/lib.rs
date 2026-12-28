//! macOS host backend for the Harmonios Darwin runtime.
//!
//! All reusable hosting logic (Mach-O two-pass loading, instruction bridging,
//! PAC stripping, guest-memory validation, trap-site accounting, and POSIX
//! callbacks) lives in `harmonios_runtime::host`. This crate stays a thin
//! macOS arm64 shell providing:
//!
//! * the macOS `ucontext_t` signal trampoline (`signals.rs`),
//! * the `sigsetjmp`/`siglongjmp` recovery frame (`recover.rs`),
//! * the `enter_guest.S` stack switch (`guest.rs`),
//! * process-wide console/log capture (`backend.rs`).

pub mod backend;
pub mod guest;
pub mod metal_bridge;
pub mod recover;
pub mod signals;

pub use backend::{Backend, Config};
pub use guest::{run, Outcome, Status};
pub use harmonios_runtime::host::image;
pub use harmonios_runtime::host::image::Image;
