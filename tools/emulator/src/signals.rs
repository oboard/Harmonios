//! macOS ARM64 signal trampoline delegating region tracking and trap-site
//! accounting to `harmonios_runtime::host`.

use harmonios_runtime::darwin::{hm_darwin_dispatch, TrapFrame};
use harmonios_runtime::host::trap::now_nanos;
use harmonios_runtime::host::{
    Image, RegionTable, Site, Stop, TrapTable, BRK_DIAG_PREFIX, BRK_SVC, BRK_TLS_PREFIX,
    BRK_UNFAIR_LOCK,
};
use std::ffi::c_void;

thread_local! {
    static SAFE_COPY_ARMED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static SAFE_COPY_BUF: std::cell::UnsafeCell<crate::recover::JumpBuffer> =
        const { std::cell::UnsafeCell::new(crate::recover::JumpBuffer([0; 256])) };
}

/// Execute `f` while armed to catch host `SIGSEGV`/`SIGBUS` (e.g. `copy_in`/`copy_out`
/// touching a `PROT_NONE` guard page inside a registered region) and return `Err(14)` (`EFAULT`).
pub unsafe fn with_safe_copy<F: FnOnce()>(f: F) -> Result<(), u32> {
    SAFE_COPY_BUF.with(|cell| {
        let buf = cell.get();
        let jumped = crate::recover::sigsetjmp(buf, 0);
        if jumped == 0 {
            SAFE_COPY_ARMED.with(|a| a.set(true));
            f();
            SAFE_COPY_ARMED.with(|a| a.set(false));
            Ok(())
        } else {
            SAFE_COPY_ARMED.with(|a| a.set(false));
            Err(14) // EFAULT
        }
    })
}

/// Darwin ARM64 `ucontext_t` as measured on macOS 27 / arm64.
/// `uc_mcontext` is a pointer at offset 48; the machine context starts with
/// `__es` (16 bytes) followed by `__ss` (`__darwin_arm_thread_state64`).
const UC_MCONTEXT_OFFSET: usize = 48;
const MCONTEXT_STATE_OFFSET: usize = 16;

#[repr(C)]
#[derive(Clone, Copy)]
struct ThreadState {
    x: [u64; 29],
    fp: u64,
    lr: u64,
    sp: u64,
    pc: u64,
    cpsr: u32,
    _flags: u32,
}

/// CPSR carry flag. Darwin syscalls report failure by setting it.
const CARRY: u32 = 1 << 29;

// Existing completeAllImageInfoTransition workaround, validated on this cache
// only. Resolve the opt-in once, outside the signal handler and before fork.
static DYLD_TRANSITION_PROBE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

pub fn configure_dyld_probe(uuid: Option<&str>) {
    let enabled = std::env::var_os("HM_PROBE_4CC664").is_some()
        && uuid == Some("3530c0a00a3e381199eee499e34f2e4c");
    DYLD_TRANSITION_PROBE.store(enabled, std::sync::atomic::Ordering::Release);
}

static ORIG:std::sync::atomic::AtomicU32=std::sync::atomic::AtomicU32::new(0);
fn twrite(addr:u64, op:u32){
    use harmonios_runtime::host::memory::*;
    unsafe{
        protect(addr as *mut _,4,false,true).unwrap();
        (addr as *mut u32).write_volatile(op);
        protect(addr as *mut _,4,true,false).unwrap();
        flush_instruction_cache(addr,addr+4);
    }
}
pub fn watch_throw(addr:u64){
    let op=unsafe{(addr as *const u32).read_volatile()};
    ORIG.store(op,std::sync::atomic::Ordering::Relaxed);
    eprintln!("THROW watch {addr:x} {op:x}");
    twrite(addr,0xd43babc0);
}
fn tread(addr:u64)->[u64;16]{
    let mut out=[0u64;16];
    unsafe{
      extern "C" {fn mach_vm_read_overwrite(t:u32,a:u64,s:u64,out:u64,len:*mut u64)->i32; static mach_task_self_:u32;}
      let mut len=0;
      mach_vm_read_overwrite(mach_task_self_,addr,128,out.as_mut_ptr() as u64,&mut len);
    }
    out
}
fn tstr(addr:u64)->String{
    let d=tread(addr);
    let raw=unsafe{std::slice::from_raw_parts(d.as_ptr() as *const u8,128)};
    raw.iter().map(|&c| if c.is_ascii_graphic()||c==32{c as char}else{'.'}).collect()
}
static REGIONS: RegionTable = RegionTable::new();
static TRAPS: TrapTable = TrapTable::new();
static INPROC_MODE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static GUEST_EXITED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static GUEST_EXIT_CODE: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

pub fn guest_exited() -> bool {
    GUEST_EXITED.load(std::sync::atomic::Ordering::Acquire)
}

pub fn guest_exit_code() -> i32 {
    GUEST_EXIT_CODE.load(std::sync::atomic::Ordering::Acquire)
}

pub fn reset_guest_exit() {
    GUEST_EXITED.store(false, std::sync::atomic::Ordering::Release);
    GUEST_EXIT_CODE.store(0, std::sync::atomic::Ordering::Release);
}

thread_local! {
    static THREAD_STOP: std::cell::Cell<Stop> = const { std::cell::Cell::new(Stop::None) };
    pub static PENDING_SETEXEC_UNWIND_TLS: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
}

pub fn set_inproc_mode(enabled: bool) {
    INPROC_MODE.store(enabled, std::sync::atomic::Ordering::Release);
}

pub fn is_inproc_mode() -> bool {
    INPROC_MODE.load(std::sync::atomic::Ordering::Acquire)
}

pub fn reset_thread_stop() {
    THREAD_STOP.with(|s| s.set(Stop::None));
}

pub fn thread_stop() -> Stop {
    THREAD_STOP.with(|s| s.get())
}

const TRACE_RING: usize = 32;
#[derive(Clone, Copy)]
struct TraceEntry {
    seq: u64,
    pc_off: u64,
    lr_off: u64,
    sys: i64,
    x0: u64,
    x1: u64,
    rc: i32,
    r0: u64,
    carry: u32,
}
static mut TRACE_BUF: [TraceEntry; TRACE_RING] = [TraceEntry {
    seq: 0,
    pc_off: 0,
    lr_off: 0,
    sys: 0,
    x0: 0,
    x1: 0,
    rc: 0,
    r0: 0,
    carry: 0,
}; TRACE_RING];
static TRACE_IDX: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn dump_trace_ring() {
    let cur = TRACE_IDX.load(std::sync::atomic::Ordering::Relaxed);
    let start = cur.saturating_sub(TRACE_RING);
    eprintln!("--- last {} syscalls ---", cur - start);
    for i in start..cur {
        let e = unsafe { TRACE_BUF[i % TRACE_RING] };
        eprintln!(
            "  #{}: pc=+{:#x} lr=+{:#x} sys={} x0={:#x} x1={:#x} -> rc={} r0={:#x} c={}",
            e.seq, e.pc_off, e.lr_off, e.sys, e.x0, e.x1, e.rc, e.r0, e.carry
        );
    }
}

pub use harmonios_runtime::host::Stop as TrapStop;

unsafe fn state_from(context: *mut c_void) -> Option<&'static mut ThreadState> {
    if context.is_null() {
        return None;
    }
    let mcontext = unsafe { *((context as *mut u8).add(UC_MCONTEXT_OFFSET) as *const *mut u8) };
    if mcontext.is_null() {
        return None;
    }
    Some(unsafe { &mut *(mcontext.add(MCONTEXT_STATE_OFFSET) as *mut ThreadState) })
}

pub fn reset_range(base: u64, end: u64, max_traps: u64) {
    TRAPS.reset(base, end, max_traps);
    REGIONS.reset();
    REGIONS.register(base, end, true);
}

pub fn reset(image: &Image, max_traps: u64) {
    TRAPS.reset(image.base, image.base + image.span, max_traps);
    REGIONS.reset();
    for segment in &image.segments {
        REGIONS.register(segment.start, segment.end, segment.writable);
    }
}

pub fn register_region(start: u64, end: u64, writable: bool) {
    REGIONS.register(start, end, writable);
}

/// Validate a guest memory access against the shared `RegionTable`.
///
/// # Safety
/// Registered regions must remain live for the duration of the guest run.
pub unsafe fn check(address: u64, size: u64, write: bool) -> Result<*mut u8, u32> {
    unsafe { REGIONS.check(address, size, write) }
}

pub fn trap_count() -> u64 {
    TRAPS.trap_count()
}

pub fn tls_trap_count() -> u64 {
    TRAPS.tls_trap_count()
}

pub fn stop() -> Stop {
    TRAPS.stop()
}

pub fn stop_label() -> &'static str {
    TRAPS.stop().label()
}

pub fn stop_pc() -> u64 {
    TRAPS.stop_pc()
}

pub fn stop_detail() -> u64 {
    TRAPS.stop_detail()
}

pub fn stop_signal() -> u32 {
    TRAPS.stop_signal()
}

pub fn mark_finished(stop: Stop, pc: u64, detail: u64) {
    TRAPS.mark_finished(stop, pc, detail, 0);
}

pub fn mark_timeout() {
    TRAPS.mark_timeout();
}

pub fn sites() -> Vec<Site> {
    TRAPS.sites()
}

extern "C" fn handler(signal: i32, info: *mut c_void, context: *mut c_void) {
    let Some(state) = (unsafe { state_from(context) }) else {
        stop_here(Stop::GuestFault, 0, 0, signal, 0);
        return;
    };
    let pc = state.pc;
    let (base, end) = TRAPS.image_range();
    let in_image = pc >= base && pc < end;

    if !matches!(signal, 5) {
        let fault_addr = if !info.is_null() {
            // Darwin arm64 siginfo_t: si_addr is at offset 24
            unsafe { *((info as *const u8).add(24) as *const u64) }
        } else {
            0
        };
        if in_image {
            let insn = unsafe { (pc as *const u32).read_volatile() };
            if DYLD_TRANSITION_PROBE.load(std::sync::atomic::Ordering::Acquire)
                && pc.wrapping_sub(base) == 0x4cc664
                && fault_addr == 0x20
            {
                eprintln!("PROBE skip 0x4cc664..0x4cc668 (prev==0)");
                state.pc = pc + 8;
                return;
            }
            if std::env::var_os("HM_THROW").is_some() || std::env::var_os("HM_TRACE_TRAPS").is_some()
                || std::env::var_os("HM_TRACE_BOOTSTRAP").is_some()
            {
                eprintln!(
                    "FAULT sig={signal} pc=+{:#x} insn={insn:#010x} addr={fault_addr:#x} x0={:#x} x1={:#x} x8={:#x} x9={:#x} lr=+{:#x} sp={:#x} fp={:#x}",
                    pc.wrapping_sub(base),
                    state.x[0],
                    state.x[1],
                    state.x[8],
                    state.x[9],
                    state.lr.wrapping_sub(base),
                    state.sp,
                    state.fp,
                );
                let mut fp = state.fp;
                for depth in 0..8 {
                    if fp == 0 || (fp & 7) != 0 {
                        break;
                    }
                    let saved_fp = unsafe { (fp as *const u64).read_volatile() };
                    let saved_lr = unsafe { ((fp + 8) as *const u64).read_volatile() };
                    if saved_lr == 0 {
                        break;
                    }
                    eprintln!(
                        "  bt[{depth}]: {saved_lr:#x} (cache+{:#x})",
                        saved_lr.wrapping_sub(base)
                    );
                    if saved_fp <= fp {
                        break;
                    }
                    fp = saved_fp;
                }
                dump_trace_ring();
            }
            stop_here(Stop::GuestFault, pc, fault_addr, signal, insn);
        } else {
            if SAFE_COPY_ARMED.with(|a| a.get()) {
                SAFE_COPY_ARMED.with(|a| a.set(false));
                SAFE_COPY_BUF.with(|cell| unsafe {
                    crate::recover::siglongjmp(cell.get(), 1);
                });
            }
            let mut info: libc::Dl_info = unsafe { std::mem::zeroed() };
            let sym_name = if unsafe { libc::dladdr(state.lr as *const c_void, &mut info) } != 0
                && !info.dli_sname.is_null()
            {
                unsafe { std::ffi::CStr::from_ptr(info.dli_sname) }
                    .to_string_lossy()
                    .into_owned()
            } else {
                String::from("?")
            };
            eprintln!(
                "RE-RAISE sig={signal} pc={pc:#x} addr={fault_addr:#x} lr={:#x} ({sym_name})",
                state.lr
            );
            re_raise(signal);
        }
        return;
    }
    if !in_image {
        if signal == libc::SIGTRAP && pc >= 0x1000_0000 && pc < 0x8000_0000_0000 {
            let insn = unsafe { (pc as *const u32).read_volatile() };
            if insn == crate::metal_bridge::BRK_MAIN_ENTRY
                && crate::metal_bridge::consume_main_entry_hook(pc)
            {
                let new_sp = state.sp.wrapping_sub(80);
                unsafe {
                    let slots = new_sp as *mut u64;
                    for i in 0..8 {
                        slots.add(i).write_volatile(state.x[i]);
                    }
                    slots.add(8).write_volatile(state.lr);
                    slots.add(9).write_volatile(pc);
                }
                state.sp = new_sp;
                state.pc = crate::metal_bridge::hm_main_entry_trampoline as *const () as usize as u64;
                return;
            }
        }
        if std::env::var_os("HM_THROW").is_some() || std::env::var_os("HM_TRACE_TRAPS").is_some() {
            let insn = if pc >= 0x1000_0000 && pc < 0x8000_0000_0000 {
                unsafe { (pc as *const u32).read_volatile() }
            } else {
                0
            };
            eprintln!(
                "OUT_OF_IMAGE sig={signal} pc={pc:#x} insn={insn:#010x} lr={:#x} x0={:#x} x1={:#x} sp={:#x}",
                state.lr, state.x[0], state.x[1], state.sp
            );
            dump_trace_ring();
        }
        stop_here(Stop::GuestFault, pc, 0, signal, 0);
        return;
    }

    let instruction = unsafe { (pc as *const u32).read_volatile() };
    if instruction==0xd43babc0{
      if ORIG.load(std::sync::atomic::Ordering::Relaxed)==0xd503201f{state.pc=pc+4;}else{twrite(pc,ORIG.load(std::sync::atomic::Ordering::Relaxed));}
      let obj=tread(state.x[0]); eprintln!("THROW lr={:x} object {obj:x?}",state.lr);
      for &a in &obj[1..3] {if a>4096 {eprintln!("THROW {:x} {}{}{} {}",a,tstr(a),tstr(a+128),tstr(a+256),tstr(tread(a)[2]));}}
      let mut fp=state.fp; for _ in 0..20{let frame=tread(fp); if frame[1]==0{break;} eprintln!("THROW bt {:x}",frame[1]);fp=frame[0];}
      return;
    }
    // Ultra-fast path for guest TLS reads (`mrs xN, tpidrro_el0` -> `brk #0x484d`):
    // skip `clock_gettime` and trap-site hashing so hot `libobjc`/`libmalloc` loops
    // spend minimum time inside `_sigtramp`.
    if instruction & !(31 << 5) == BRK_TLS_PREFIX {
        let register = ((instruction >> 5) & 31) as usize;
        if register != 31 {
            let process = crate::guest::process();
            let runtime_tsd = if !process.is_null() {
                unsafe { harmonios_runtime::darwin::hm_process_tsd_base(process) }
            } else {
                0
            };
            state.x[register] = if runtime_tsd != 0 {
                runtime_tsd
            } else {
                crate::guest::tsd_base()
            };
        }
        TRAPS.inc_tls_trap();
        state.pc = pc + 4;
        return;
    }
    if instruction == BRK_UNFAIR_LOCK {
        state.pc = state.lr;
        return;
    }
    if instruction == crate::metal_bridge::BRK_MAIN_ENTRY
        && crate::metal_bridge::consume_main_entry_hook(pc)
    {
        let new_sp = state.sp.wrapping_sub(80);
        unsafe {
            let slots = new_sp as *mut u64;
            for i in 0..8 {
                slots.add(i).write_volatile(state.x[i]);
            }
            slots.add(8).write_volatile(state.lr);
            slots.add(9).write_volatile(pc);
        }
        state.sp = new_sp;
        state.pc = crate::metal_bridge::hm_main_entry_trampoline as *const () as usize as u64;
        return;
    }
    let entered = now_nanos();
    let (traps, limit) = TRAPS.next_trap();
    if limit != 0 && traps > limit {
        stop_here(Stop::TrapLimit, pc, traps, signal, instruction);
        return;
    }
    if instruction & 0xffe0_001f == BRK_DIAG_PREFIX {
        stop_here(Stop::UnhandledTrap, pc, instruction.into(), signal, instruction);
        return;
    }
    if instruction != BRK_SVC {
        if std::env::var_os("HM_TRACE_TRAPS").is_some()
            || std::env::var_os("HM_TRACE_BOOTSTRAP").is_some()
        {
            eprintln!(
                "UNHANDLED_BRK pc=+{:#x} insn={instruction:#010x} x0={:#x} x1={:#x} lr=+{:#x} sp={:#x} fp={:#x}",
                pc.wrapping_sub(base),
                state.x[0],
                state.x[1],
                state.lr.wrapping_sub(base),
                state.sp,
                state.fp,
            );
            if state.x[0] >= 0x1000_0000 && state.x[0] < 0x8000_0000_0000 {
                let mut buf = [0u8; 256];
                let ptr = state.x[0] as *const u8;
                let mut len = 0usize;
                while len < buf.len() {
                    let b = unsafe { ptr.add(len).read_volatile() };
                    if b == 0 {
                        break;
                    }
                    buf[len] = b;
                    len += 1;
                }
                if len >= 4 && buf[..len].iter().all(|b| b.is_ascii_graphic() || *b == b' ' || *b == b'\n') {
                    eprintln!("  x0_str: {:?}", String::from_utf8_lossy(&buf[..len]));
                }
            }
            let mut fp = state.fp;
            for depth in 0..8 {
                if fp == 0 || (fp & 7) != 0 {
                    break;
                }
                let saved_fp = unsafe { (fp as *const u64).read_volatile() };
                let saved_lr = unsafe { ((fp + 8) as *const u64).read_volatile() };
                if saved_lr == 0 {
                    break;
                }
                eprintln!(
                    "  bt[{depth}]: {saved_lr:#x} (cache+{:#x})",
                    saved_lr.wrapping_sub(base)
                );
                if saved_fp <= fp {
                    break;
                }
                fp = saved_fp;
            }
            dump_trace_ring();
        }
        stop_here(Stop::UnhandledTrap, pc, instruction.into(), signal, instruction);
        return;
    }

    let mut frame = TrapFrame {
        number: state.x[16] as i64,
        arguments: [
            state.x[0],
            state.x[1],
            state.x[2],
            state.x[3],
            state.x[4],
            state.x[5],
            state.x[6],
            state.x[7],
        ],
        result: [0, 0],
        nzcv: u64::from(state.cpsr),
    };
    if let Some(pre_val) = std::env::var_os("HM_TRACE_PRE") {
        let min_traps = pre_val
            .to_str()
            .and_then(|s| s.parse::<u64>().ok())
            .filter(|&n| n > 1)
            .unwrap_or(45400);
        if traps >= min_traps {
            eprintln!(
                "pre #{traps}: pc=+{:#x} lr=+{:#x} sys={} x0={:#x} x1={:#x} x2={:#x}",
                pc.wrapping_sub(base),
                state.lr.wrapping_sub(base),
                frame.number,
                state.x[0],
                state.x[1],
                state.x[2],
            );
        }
    }
    let m2_bits = state.x[2] as u32;
    let m2_send_sz = (state.x[2] >> 32) as u32;
    let m2_rem = state.x[3] as u32;
    let m2_loc = (state.x[3] >> 32) as u32;
    let m2_id = (state.x[4] >> 32) as u32;
    let m2_opts = state.x[1];
    let m2_data = state.x[0];
    if matches!(frame.number, 515 | 544)
        && state.x[0] == 0x100_0001
        && state.x[2] == 0
        && state.x[3] == 0
        && std::env::var_os("HM_TRACE_ULOCK_BT").is_some()
    {
        let fmt = |addr: u64| {
            if base != 0 && addr >= base && addr < end {
                format!("cache+{:#x}", addr - base)
            } else {
                format!("{addr:#x}")
            }
        };
        let mut s = format!(
            "[ulock_bt num={} op={:#x} addr={:#x} val={:#x}] pc={} lr={}",
            frame.number, state.x[0], state.x[1], state.x[2], fmt(pc), fmt(state.lr)
        );
        let mut fp = state.fp;
        for _ in 0..8 {
            if fp == 0 || (fp & 7) != 0 {
                break;
            }
            let next_fp = unsafe { *(fp as *const u64) };
            let ret = unsafe { *((fp + 8) as *const u64) };
            s.push_str(&format!(" -> {}", fmt(ret & 0x0000_7fff_ffff_ffff)));
            if next_fp <= fp || next_fp - fp > 0x10_0000 {
                break;
            }
            fp = next_fp;
        }
        eprintln!("{s}");
    }
    let process = crate::guest::process();
    let is_dev_oslog = matches!(frame.number, 5 | 398)
        && frame.arguments[0] != 0
        && {
            let mut path_buf = [0u8; 12];
            for (i, b) in path_buf.iter_mut().enumerate() {
                let v = unsafe { ((frame.arguments[0] + i as u64) as *const u8).read_volatile() };
                *b = v;
                if v == 0 {
                    break;
                }
            }
            path_buf.starts_with(b"/dev/oslog\0")
        };
    let result = if is_dev_oslog {
        // Avoid falling through to macOS host /dev/oslog (crw------- _logd:_logd -> EACCES).
        frame.result = [2, 0]; // ENOENT: logd handles ENOENT cleanly by skipping kernel buffer.
        frame.nzcv |= CARRY as u64;
        0
    } else {
        unsafe { hm_darwin_dispatch(process, &mut frame) }
    };
    if crate::backend::PENDING_SETEXEC_UNWIND
        .swap(false, std::sync::atomic::Ordering::AcqRel)
        || PENDING_SETEXEC_UNWIND_TLS.with(|c| c.replace(false))
    {
        TRAPS.record_site(pc, instruction, 1, now_nanos().saturating_sub(entered));
        unsafe { crate::recover::escape(pc) };
    }
    let post_left = harmonios_runtime::darwin::xpc::PID1_DELIVER_TRACE_LEFT
        .load(std::sync::atomic::Ordering::Acquire);
    if post_left > 0 && post_left <= 80 {
        let idx = harmonios_runtime::darwin::xpc::PID1_DELIVER_TRACE_LEFT
            .fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
        if idx > 0 && idx <= 80 {
            let carry = ((frame.nzcv >> 29) & 1) as u32;
            eprintln!(
                "after_388 #{idx}: sys={} pc=+{:#x} lr=+{:#x} x0={:#x} x1={:#x} x2={:#x} x3={:#x} x4={:#x} -> rc={result} r0={:#x} c={carry}",
                frame.number,
                pc.wrapping_sub(base),
                state.lr.wrapping_sub(base),
                state.x[0],
                state.x[1],
                state.x[2],
                state.x[3],
                state.x[4],
                frame.result[0],
            );
        }
    }
    static TRACE_LAUNCHD_LOG: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *TRACE_LAUNCHD_LOG.get_or_init(|| std::env::var_os("HM_TRACE_LAUNCHD_LOG").is_some())
        && frame.number == 4
        && state.x[0] == 8
        && state.x[1] >= 0x1000_0000
        && state.x[1] < 0x8000_0000_0000
    {
        let n = (state.x[2] as usize).min(240);
        let mut buf = vec![0u8; n];
        for (i, b) in buf.iter_mut().enumerate() {
            *b = unsafe { ((state.x[1] + i as u64) as *const u8).read_volatile() };
        }
        eprintln!("[fd8] {}", String::from_utf8_lossy(&buf).trim_end());
    }
    static TRACE_PORT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *TRACE_PORT.get_or_init(|| std::env::var_os("HM_TRACE_PORT").is_some())
        && matches!(frame.number, -26 | -25 | -24 | -19 | -18 | -16)
    {
        let interesting = (state.x[1] & 0xff00) == 0x0e00
            || (frame.result[0] & 0xff00) == 0x0e00
            || (state.x[1] & 0xff00) == 0x1500
            || (frame.result[0] & 0xff00) == 0x1500;
        if interesting {
            eprintln!(
                "port #{traps}: sys={} lr=+{:#x} x0={:#x} x1={:#x} x2={:#x} -> r0={:#x}",
                frame.number,
                state.lr.wrapping_sub(base),
                state.x[0],
                state.x[1],
                state.x[2],
                frame.result[0]
            );
        }
    }
    static TRACE_MACH: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *TRACE_MACH.get_or_init(|| std::env::var_os("HM_TRACE_MACH").is_some()) && frame.number == -47 {
        let is_vec = (m2_opts & 0x1_0000_0000) != 0;
        if is_vec && (m2_opts & 0x1) != 0 && m2_data >= 0x1000_0000 && m2_data < 0x8000_0000_0000 {
            let vptr = m2_data as *const u64;
            let msg_ptr = unsafe { vptr.read_volatile() };
            let msg_sz = unsafe { ((m2_data + 16) as *const u32).read_volatile() } as usize;
            if msg_ptr >= 0x1000_0000 && msg_ptr < 0x8000_0000_0000 && msg_sz >= 24 {
                let h = msg_ptr as *const u32;
                let rem = unsafe { h.add(2).read_volatile() };
                let loc = unsafe { h.add(3).read_volatile() };
                let id = unsafe { h.add(5).read_volatile() };
                let mut svc = String::new();
                if msg_sz > 24 {
                    let n = (msg_sz - 24).min(220);
                    let mut buf = vec![0u8; n];
                    for (i, b) in buf.iter_mut().enumerate() {
                        *b = unsafe { ((msg_ptr + 24 + i as u64) as *const u8).read_volatile() };
                    }
                    if let Some(pos) = buf.windows(10).position(|w| w == b"com.apple.") {
                        let end = buf[pos..]
                            .iter()
                            .position(|b| *b == 0 || !b.is_ascii_graphic())
                            .unwrap_or(buf.len() - pos);
                        svc = String::from_utf8_lossy(&buf[pos..pos + end]).into_owned();
                    }
                }
                eprintln!(
                    "mach2v #{traps}: opts={m2_opts:#x} sz={msg_sz} rem={rem:#x} loc={loc:#x} id={id:#x} -> r0={:#x} {svc}",
                    frame.result[0]
                );
            }
        } else if m2_id != 0 || frame.result[0] != 0 {
            eprintln!(
                "mach2 #{traps}: opts={m2_opts:#x} bits={m2_bits:#x} ssz={m2_send_sz} rem={m2_rem:#x} loc={m2_loc:#x} id={m2_id:#x} -> r0={:#x}",
                frame.result[0]
            );
        }
    }
    let carry = ((frame.nzcv >> 29) & 1) as u32;
    {
        let slot = TRACE_IDX.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        unsafe {
            TRACE_BUF[slot % TRACE_RING] = TraceEntry {
                seq: traps,
                pc_off: pc.wrapping_sub(base),
                lr_off: state.lr.wrapping_sub(base),
                sys: frame.number,
                x0: state.x[0],
                x1: state.x[1],
                rc: result as i32,
                r0: frame.result[0],
                carry,
            };
        }
    }
    if std::env::var_os("HM_TRACE_ERRS").is_some()
        && (result != 0
            || carry != 0
            || traps >= 7340
            || matches!(frame.number, 360 | 366 | 367 | 368 | 369 | 374 | 375 | 376))
    {
        if traps < 7420 || result != 0 || carry != 0 {
            eprintln!(
                "err/wq #{traps}: pc=+{:#x} lr=+{:#x} sys={} x0={:#x} x1={:#x} -> rc={result} r0={:#x} c={carry}",
                pc.wrapping_sub(base),
                state.lr.wrapping_sub(base),
                frame.number,
                state.x[0],
                state.x[1],
                frame.result[0],
            );
        }
    }
    if std::env::var_os("HM_TRACE_TRAPS").is_some() && traps <= 40 {
        let mm_slot = base.wrapping_add(0x6af50bc8);
        let mm_ptr = if mm_slot >= base && mm_slot + 8 <= end {
            unsafe { (mm_slot as *const u64).read_volatile() }
        } else {
            0
        };
        let prev = if mm_ptr >= base && mm_ptr + 0x50 <= end {
            unsafe { ((mm_ptr + 0x48) as *const u64).read_volatile() }
        } else {
            0
        };
        eprintln!(
            "trap #{traps}: pc=+{:#x} lr=+{:#x} sys={} x0={:#x} -> rc={result} r0={:#x} c={} mm={mm_ptr:#x} prev={prev:#x}",
            pc.wrapping_sub(base),
            state.lr.wrapping_sub(base),
            frame.number,
            state.x[0],
            frame.result[0],
            (frame.nzcv >> 29) & 1,
        );
    }
    if result != 0 {
        // Like native/platform/execution_probe/darwin_dispatch.cpp, write the
        // errno/carry result (e.g. ENOSYS) back and resume so dyld can probe
        // optional syscalls without terminating the run.
        TRAPS.record_site(pc, instruction, 4, now_nanos().saturating_sub(entered));
        if frame.number == 1 {
        // Darwin SYS_exit(status): mark the guest process exited so run_dyld_inner
        // stops waiting immediately and notifies launchd via the supervisor.
        GUEST_EXIT_CODE.store(state.x[0] as i32, std::sync::atomic::Ordering::Release);
        GUEST_EXITED.store(true, std::sync::atomic::Ordering::Release);
        TRAPS.record_site(pc, instruction, 1, now_nanos().saturating_sub(entered));
        unsafe { crate::recover::escape(pc) };
    }
    if frame.number == 361 && carry == 0 {
        eprintln!("BsdthreadTerminate unwind pc=+{:#x}", pc.wrapping_sub(base));
        // BsdthreadTerminate (e.g. main thread calling dispatch_main() or a
        // worker pthread exiting): unwind cleanly back to the host frame.
        TRAPS.record_site(pc, instruction, 1, now_nanos().saturating_sub(entered));
        unsafe { crate::recover::escape(pc) };
    }
    if frame.number == 368 && matches!(state.x[0], 0x04 | 0x40 | 0x100) && carry == 0 {
        // workq_kernreturn(WQOPS_THREAD_RETURN / KEVENT_RETURN / WORKLOOP_RETURN):
        // apply any deferred kevent_id/kevent_qos changelist (e.g. NOTE_WL_SYNC_WAKE)
        // before parking the worker back into spawn_workqueue_workers, mirroring
        // native/platform/execution_probe/darwin_dispatch.cpp.
        if frame.arguments[2] != 0 {
            let wl = crate::guest::worker_workloop();
            let workloop_return = wl != 0;
            let mut changes = TrapFrame {
                number: if workloop_return { 375 } else { 374 },
                arguments: [
                    if workloop_return { wl } else { u64::MAX },
                    frame.arguments[1],
                    frame.arguments[2],
                    0,
                    0,
                    0,
                    0,
                    if workloop_return { 0x403 } else { 0x23 },
                ],
                result: [0; 2],
                nzcv: 0,
            };
            let _ = unsafe { hm_darwin_dispatch(process, &mut changes) };
        }
        TRAPS.record_site(pc, instruction, 1, now_nanos().saturating_sub(entered));
        unsafe { crate::recover::escape(pc) };
    }
    state.x[0] = frame.result[0];
        state.x[1] = frame.result[1];
        if frame.nzcv & 1 << 29 != 0 {
            state.cpsr |= CARRY;
        } else {
            state.cpsr &= !CARRY;
        }
        state.pc = pc + 4;
        return;
    }
    if frame.number == 1 {
        // Darwin SYS_exit(status): mark the guest process exited so run_dyld_inner
        // stops waiting immediately and notifies launchd via the supervisor.
        GUEST_EXIT_CODE.store(state.x[0] as i32, std::sync::atomic::Ordering::Release);
        GUEST_EXITED.store(true, std::sync::atomic::Ordering::Release);
        TRAPS.record_site(pc, instruction, 1, now_nanos().saturating_sub(entered));
        unsafe { crate::recover::escape(pc) };
    }
    if frame.number == 361 && carry == 0 {
        eprintln!("BsdthreadTerminate unwind pc=+{:#x}", pc.wrapping_sub(base));
        // BsdthreadTerminate (e.g. main thread calling dispatch_main() or a
        // worker pthread exiting): unwind cleanly back to the host frame.
        TRAPS.record_site(pc, instruction, 1, now_nanos().saturating_sub(entered));
        unsafe { crate::recover::escape(pc) };
    }
    if frame.number == 368 && matches!(state.x[0], 0x04 | 0x40 | 0x100) && carry == 0 {
        // workq_kernreturn(WQOPS_THREAD_RETURN / KEVENT_RETURN / WORKLOOP_RETURN):
        // apply any deferred kevent_id/kevent_qos changelist (e.g. NOTE_WL_SYNC_WAKE)
        // before parking the worker back into spawn_workqueue_workers, mirroring
        // native/platform/execution_probe/darwin_dispatch.cpp.
        if frame.arguments[2] != 0 {
            let wl = crate::guest::worker_workloop();
            let workloop_return = wl != 0;
            let mut changes = TrapFrame {
                number: if workloop_return { 375 } else { 374 },
                arguments: [
                    if workloop_return { wl } else { u64::MAX },
                    frame.arguments[1],
                    frame.arguments[2],
                    0,
                    0,
                    0,
                    0,
                    if workloop_return { 0x403 } else { 0x23 },
                ],
                result: [0; 2],
                nzcv: 0,
            };
            let _ = unsafe { hm_darwin_dispatch(process, &mut changes) };
        }
        TRAPS.record_site(pc, instruction, 1, now_nanos().saturating_sub(entered));
        unsafe { crate::recover::escape(pc) };
    }
    state.x[0] = frame.result[0];
    state.x[1] = frame.result[1];
    if frame.nzcv & 1 << 29 != 0 {
        state.cpsr |= CARRY;
    } else {
        state.cpsr &= !CARRY;
    }
    TRAPS.record_site(pc, instruction, 1, now_nanos().saturating_sub(entered));
    state.pc = pc + 4;
}

fn stop_here(stop: Stop, pc: u64, detail: u64, signal: i32, instruction: u32) {
    if is_inproc_mode() {
        THREAD_STOP.with(|s| s.set(stop));
    } else {
        TRAPS.mark_finished(stop, pc, detail, signal as u32);
    }
    if instruction != 0 {
        TRAPS.record_site(pc, instruction, 5, 0);
    }
    unsafe { crate::recover::escape(pc) };
}

fn re_raise(signal: i32) {
    unsafe {
        libc::signal(signal, libc::SIG_DFL);
        libc::raise(signal);
    }
}

pub fn install() -> Result<(), String> {
    let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
    action.sa_sigaction = handler as *const () as usize;
    action.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK | libc::SA_NODEFER;
    unsafe {
        libc::sigemptyset(&mut action.sa_mask);
    }
    for signal in [libc::SIGTRAP, libc::SIGSEGV, libc::SIGBUS, libc::SIGILL] {
        if unsafe { libc::sigaction(signal, &action, std::ptr::null_mut()) } != 0 {
            return Err(format!(
                "install handler for signal {signal}: {}",
                std::io::Error::last_os_error()
            ));
        }
    }
    Ok(())
}

pub struct SignalStack {
    mapping: *mut u8,
    size: usize,
}

impl SignalStack {
    pub fn new() -> Result<Self, String> {
        let size = 512 * 1024;
        unsafe {
            let mapping = libc::mmap(
                std::ptr::null_mut(),
                size,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                -1,
                0,
            );
            if mapping == libc::MAP_FAILED {
                return Err(format!(
                    "alternate signal stack: {}",
                    std::io::Error::last_os_error()
                ));
            }
            let stack = libc::stack_t {
                ss_sp: mapping,
                ss_size: size,
                ss_flags: 0,
            };
            if libc::sigaltstack(&stack, std::ptr::null_mut()) != 0 {
                libc::munmap(mapping, size);
                return Err(format!(
                    "sigaltstack: {}",
                    std::io::Error::last_os_error()
                ));
            }
            Ok(Self {
                mapping: mapping as *mut u8,
                size,
            })
        }
    }
}

impl Drop for SignalStack {
    fn drop(&mut self) {
        unsafe {
            libc::munmap(self.mapping as *mut c_void, self.size);
        }
    }
}
