//! Darwin POSIX shared memory (`shm_open` 266, `shm_unlink` 267)
//! and POSIX named semaphores (`sem_open` 268, `sem_close` 269, `sem_unlink` 270,
//! `sem_wait` 271 / `sem_wait_nocancel` 420, `sem_trywait` 272, `sem_post` 273).
//!
//! `shm_open` maps sanitized names onto host files inside `${shared_fd_dir}/posix_shm/`
//! so `ftruncate`, `fstat`, and `mmap(MAP_SHARED)` share physical pages across all
//! VPM virtual processes (e.g. `notifyd`'s `apple.shm.notification_center`).
//! `sem_open` returns an opaque non-zero `sem_t*` handle backed by a cross-VPM
//! atomic counter + `Condvar` (XNU `bsd/kern/posix_sem.c` never dereferences `sem_t*`
//! in user space).

use super::abi::{Errno, Syscall};
use super::{vpm_proc, Process, TrapFrame};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;

const DARWIN_O_ACCMODE: u32 = 0x0003;
const DARWIN_O_RDONLY: u32 = 0x0000;
const DARWIN_O_WRONLY: u32 = 0x0001;
const DARWIN_O_RDWR: u32 = 0x0002;
const DARWIN_O_CREAT: u32 = 0x0200;
const DARWIN_O_TRUNC: u32 = 0x0400;
const DARWIN_O_EXCL: u32 = 0x0800;

const SEM_VALUE_MAX: u32 = 32767;
const SEM_HANDLE_BASE: u64 = 0x5345_0000;

#[cfg(unix)]
struct SharedSemPage {
    ptr: *mut u8,
    len: usize,
}

#[cfg(unix)]
unsafe impl Send for SharedSemPage {}
#[cfg(unix)]
unsafe impl Sync for SharedSemPage {}

#[cfg(unix)]
impl Drop for SharedSemPage {
    fn drop(&mut self) {
        unsafe {
            let _ = libc::munmap(self.ptr.cast::<libc::c_void>(), self.len);
        }
    }
}

#[cfg(unix)]
impl SharedSemPage {
    #[inline]
    fn atomic(&self) -> &AtomicU32 {
        // Safety: mmap returns page-aligned memory of at least 4096 bytes.
        unsafe { &*(self.ptr as *const AtomicU32) }
    }
}

struct PosixSemObject {
    value: AtomicU32,
    #[cfg(unix)]
    shared: Option<SharedSemPage>,
    wait_lock: Mutex<()>,
    cv: Condvar,
}

impl PosixSemObject {
    #[inline]
    fn counter(&self) -> &AtomicU32 {
        #[cfg(unix)]
        if let Some(ref s) = self.shared {
            return s.atomic();
        }
        &self.value
    }

    #[inline]
    fn is_shared(&self) -> bool {
        #[cfg(unix)]
        {
            self.shared.is_some()
        }
        #[cfg(not(unix))]
        {
            false
        }
    }
}

#[derive(Default)]
struct SemRegistry {
    next_handle: u64,
    named: HashMap<String, Arc<PosixSemObject>>,
    handles: HashMap<(u32, u64), Arc<PosixSemObject>>,
}

static SEM_REGISTRY: OnceLock<Mutex<SemRegistry>> = OnceLock::new();

fn sem_registry() -> &'static Mutex<SemRegistry> {
    SEM_REGISTRY.get_or_init(|| Mutex::new(SemRegistry::default()))
}

fn posix_shm_dir() -> String {
    let base = crate::iosurface::shared_fd_dir();
    format!("{}/posix_shm", base.trim_end_matches('/'))
}

/// Clear any stale POSIX shared-memory backing files and named semaphores
/// from an earlier boot session.
pub fn reset_for_boot() {
    let dir = posix_shm_dir();
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for ent in entries.flatten() {
            let _ = std::fs::remove_file(ent.path());
        }
    }
    let _ = std::fs::create_dir_all(&dir);
    if let Some(reg) = SEM_REGISTRY.get() {
        let mut guard = reg.lock().unwrap_or_else(|e| e.into_inner());
        guard.named.clear();
        guard.handles.clear();
    }
}

/// Release any open `sem_t*` handles held by `pid` on process exit.
pub fn cleanup_process(pid: u32) {
    if let Some(reg) = SEM_REGISTRY.get() {
        let mut guard = reg.lock().unwrap_or_else(|e| e.into_inner());
        guard.handles.retain(|&(owner_pid, _), _| owner_pid != pid);
    }
}

fn sanitize_ipc_name(process: &Process, addr: u64) -> Result<String, Errno> {
    if addr == 0 {
        return Err(Errno::Efault);
    }
    let raw = vpm_proc::copy_in_cstring(process, addr, 256)?;
    let trimmed = raw.trim_start_matches('/');
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return Err(Errno::Einval);
    }
    if raw.len() > 255 {
        return Err(Errno::Enametoolong);
    }
    let mut safe = String::with_capacity(trimmed.len());
    for ch in trimmed.chars() {
        if ch == '/' || ch == '\0' {
            safe.push('_');
        } else {
            safe.push(ch);
        }
    }
    Ok(safe)
}

#[cfg(unix)]
fn host_errno_to_darwin(host_err: i32) -> Errno {
    match host_err {
        1 => Errno::Eperm,
        2 => Errno::Enoent,
        9 => Errno::Ebadf,
        12 => Errno::Enomem,
        13 => Errno::Eacces,
        14 => Errno::Efault,
        17 => Errno::Eexist,
        22 => Errno::Einval,
        24 => Errno::Emfile,
        28 => Errno::Enospc,
        36 | 63 => Errno::Enametoolong,
        _ => Errno::Eio,
    }
}

#[cfg(unix)]
fn dispatch_shm_open(process: &Process, frame: &mut TrapFrame) -> bool {
    use std::ffi::{c_char, CString};
    extern "C" {
        fn open(path: *const c_char, oflag: i32, ...) -> i32;
        fn close(fd: i32) -> i32;
    }

    let safe = match sanitize_ipc_name(process, frame.arguments[0]) {
        Ok(s) => s,
        Err(e) => return process.complete_bsd_errno(frame, e),
    };
    let oflag = frame.arguments[1] as u32;
    let mode = ((frame.arguments[2] as u32) & 0o777) | 0o600;

    let acc = match oflag & DARWIN_O_ACCMODE {
        DARWIN_O_RDONLY => 0,
        DARWIN_O_WRONLY => 1,
        DARWIN_O_RDWR => 2,
        _ => return process.complete_bsd_errno(frame, Errno::Einval),
    };

    #[cfg(target_os = "macos")]
    let host_flags = {
        let mut f = acc | 0x0100_0000; // O_CLOEXEC
        if (oflag & DARWIN_O_CREAT) != 0 {
            f |= 0x0200;
        }
        if (oflag & DARWIN_O_TRUNC) != 0 {
            f |= 0x0400;
        }
        if (oflag & DARWIN_O_EXCL) != 0 {
            f |= 0x0800;
        }
        f
    };
    #[cfg(not(target_os = "macos"))]
    let host_flags = {
        let mut f = acc | 0x0008_0000; // O_CLOEXEC
        if (oflag & DARWIN_O_CREAT) != 0 {
            f |= 0x0040;
        }
        if (oflag & DARWIN_O_EXCL) != 0 {
            f |= 0x0080;
        }
        if (oflag & DARWIN_O_TRUNC) != 0 {
            f |= 0x0200;
        }
        f
    };

    let dir = posix_shm_dir();
    let _ = std::fs::create_dir_all(&dir);
    let host_path = format!("{dir}/shm_{safe}");
    let Ok(c_path) = CString::new(host_path) else {
        return process.complete_bsd_errno(frame, Errno::Einval);
    };

    let host_fd = unsafe { open(c_path.as_ptr(), host_flags, mode) };
    if host_fd < 0 {
        let err = std::io::Error::last_os_error()
            .raw_os_error()
            .unwrap_or(2);
        return process.complete_bsd_errno(frame, host_errno_to_darwin(err));
    }

    let vfs_tag = format!("/dev/shm/{safe}");
    if let Some(gfd) = process.files.insert_path(host_fd, vfs_tag.as_bytes()) {
        process.complete_bsd_ok(frame, u64::from(gfd))
    } else {
        unsafe {
            close(host_fd);
        }
        process.complete_bsd_errno(frame, Errno::Emfile)
    }
}

#[cfg(not(unix))]
fn dispatch_shm_open(process: &Process, frame: &mut TrapFrame) -> bool {
    process.complete_bsd_errno(frame, Errno::Enosys)
}

fn dispatch_shm_unlink(process: &Process, frame: &mut TrapFrame) -> bool {
    let safe = match sanitize_ipc_name(process, frame.arguments[0]) {
        Ok(s) => s,
        Err(e) => return process.complete_bsd_errno(frame, e),
    };
    let host_path = format!("{}/shm_{safe}", posix_shm_dir());
    match std::fs::remove_file(&host_path) {
        Ok(()) => process.complete_bsd_ok(frame, 0),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            process.complete_bsd_errno(frame, Errno::Enoent)
        }
        Err(_) => process.complete_bsd_errno(frame, Errno::Eperm),
    }
}

#[cfg(unix)]
fn open_shared_sem_at(
    dir: &str,
    safe: &str,
    create: bool,
    excl: bool,
    init_val: u32,
) -> Result<Arc<PosixSemObject>, Errno> {
    use std::os::unix::io::AsRawFd;
    let _ = std::fs::create_dir_all(dir);
    let host_path = format!("{dir}/sem_{safe}");
    let (file, newly_created) = if create {
        match std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&host_path)
        {
            Ok(f) => (f, true),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                if excl {
                    return Err(Errno::Eexist);
                }
                let f = std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(&host_path)
                    .map_err(|_| Errno::Eacces)?;
                (f, false)
            }
            Err(_) => return Err(Errno::Eacces),
        }
    } else {
        let f = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&host_path)
            .map_err(|e| {
                if e.kind() == std::io::ErrorKind::NotFound {
                    Errno::Enoent
                } else {
                    Errno::Eacces
                }
            })?;
        (f, false)
    };

    const PAGE_LEN: usize = 4096;
    if newly_created {
        file.set_len(PAGE_LEN as u64).map_err(|_| Errno::Eio)?;
    } else if file.metadata().map(|m| m.len()).unwrap_or(0) < PAGE_LEN as u64 {
        let _ = file.set_len(PAGE_LEN as u64);
    }

    let ptr = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            PAGE_LEN,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED,
            file.as_raw_fd(),
            0,
        )
    };
    if ptr == libc::MAP_FAILED || ptr.is_null() {
        return Err(Errno::Enomem);
    }
    let page = SharedSemPage {
        ptr: ptr.cast::<u8>(),
        len: PAGE_LEN,
    };
    if newly_created {
        page.atomic().store(init_val, Ordering::Release);
    }
    Ok(Arc::new(PosixSemObject {
        value: AtomicU32::new(0),
        shared: Some(page),
        wait_lock: Mutex::new(()),
        cv: Condvar::new(),
    }))
}

fn dispatch_sem_open(process: &Process, frame: &mut TrapFrame) -> bool {
    let safe = match sanitize_ipc_name(process, frame.arguments[0]) {
        Ok(s) => s,
        Err(e) => return process.complete_bsd_errno(frame, e),
    };
    let oflag = frame.arguments[1] as u32;
    let create = (oflag & DARWIN_O_CREAT) != 0;
    let excl = (oflag & DARWIN_O_EXCL) != 0;
    let init_val = frame.arguments[3] as i32;

    if create && !(0..=SEM_VALUE_MAX as i32).contains(&init_val) {
        return process.complete_bsd_errno(frame, Errno::Einval);
    }

    #[cfg(unix)]
    if crate::mach_hub::ipc_transport().is_some() {
        let dir = posix_shm_dir();
        let obj = match open_shared_sem_at(&dir, &safe, create, excl, init_val.max(0) as u32) {
            Ok(o) => o,
            Err(e) => return process.complete_bsd_errno(frame, e),
        };
        let mut reg = sem_registry().lock().unwrap_or_else(|e| e.into_inner());
        reg.next_handle = reg.next_handle.wrapping_add(1).max(1);
        let handle = SEM_HANDLE_BASE.saturating_add(reg.next_handle);
        reg.handles.insert((process.pid, handle), obj);
        return process.complete_bsd_ok(frame, handle);
    }

    let mut reg = sem_registry().lock().unwrap_or_else(|e| e.into_inner());
    let obj = if let Some(existing) = reg.named.get(&safe).cloned() {
        if create && excl {
            return process.complete_bsd_errno(frame, Errno::Eexist);
        }
        existing
    } else if create {
        let created = Arc::new(PosixSemObject {
            value: AtomicU32::new(init_val as u32),
            #[cfg(unix)]
            shared: None,
            wait_lock: Mutex::new(()),
            cv: Condvar::new(),
        });
        reg.named.insert(safe, created.clone());
        created
    } else {
        return process.complete_bsd_errno(frame, Errno::Enoent);
    };

    reg.next_handle = reg.next_handle.wrapping_add(1).max(1);
    let handle = SEM_HANDLE_BASE.saturating_add(reg.next_handle);
    reg.handles.insert((process.pid, handle), obj);
    process.complete_bsd_ok(frame, handle)
}

fn dispatch_sem_close(process: &Process, frame: &mut TrapFrame) -> bool {
    let handle = frame.arguments[0];
    let mut reg = sem_registry().lock().unwrap_or_else(|e| e.into_inner());
    if reg.handles.remove(&(process.pid, handle)).is_some() {
        process.complete_bsd_ok(frame, 0)
    } else {
        process.complete_bsd_errno(frame, Errno::Einval)
    }
}

fn dispatch_sem_unlink(process: &Process, frame: &mut TrapFrame) -> bool {
    let safe = match sanitize_ipc_name(process, frame.arguments[0]) {
        Ok(s) => s,
        Err(e) => return process.complete_bsd_errno(frame, e),
    };
    #[cfg(unix)]
    if crate::mach_hub::ipc_transport().is_some() {
        let host_path = format!("{}/sem_{safe}", posix_shm_dir());
        let file_removed = std::fs::remove_file(&host_path).is_ok();
        let mem_removed = {
            let mut reg = sem_registry().lock().unwrap_or_else(|e| e.into_inner());
            reg.named.remove(&safe).is_some()
        };
        if file_removed || mem_removed {
            return process.complete_bsd_ok(frame, 0);
        }
        return process.complete_bsd_errno(frame, Errno::Enoent);
    }
    let mut reg = sem_registry().lock().unwrap_or_else(|e| e.into_inner());
    if reg.named.remove(&safe).is_some() {
        process.complete_bsd_ok(frame, 0)
    } else {
        process.complete_bsd_errno(frame, Errno::Enoent)
    }
}

fn lookup_sem_handle(pid: u32, handle: u64) -> Option<Arc<PosixSemObject>> {
    let reg = sem_registry().lock().unwrap_or_else(|e| e.into_inner());
    reg.handles.get(&(pid, handle)).cloned()
}

fn dispatch_sem_post(process: &Process, frame: &mut TrapFrame) -> bool {
    let Some(sem) = lookup_sem_handle(process.pid, frame.arguments[0]) else {
        return process.complete_bsd_errno(frame, Errno::Einval);
    };
    let counter = sem.counter();
    let mut cur = counter.load(Ordering::Acquire);
    loop {
        if cur >= SEM_VALUE_MAX {
            return process.complete_bsd_errno(frame, Errno::Erange);
        }
        match counter.compare_exchange_weak(cur, cur + 1, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => break,
            Err(actual) => cur = actual,
        }
    }
    let _g = sem.wait_lock.lock().unwrap_or_else(|e| e.into_inner());
    sem.cv.notify_one();
    process.complete_bsd_ok(frame, 0)
}

fn dispatch_sem_wait(process: &Process, frame: &mut TrapFrame, try_only: bool) -> bool {
    let Some(sem) = lookup_sem_handle(process.pid, frame.arguments[0]) else {
        return process.complete_bsd_errno(frame, Errno::Einval);
    };
    let counter = sem.counter();
    let wait_slice = if sem.is_shared() {
        Duration::from_millis(5)
    } else {
        Duration::from_millis(200)
    };
    loop {
        let mut cur = counter.load(Ordering::Acquire);
        while cur > 0 {
            match counter.compare_exchange_weak(
                cur,
                cur - 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return process.complete_bsd_ok(frame, 0),
                Err(actual) => cur = actual,
            }
        }
        if try_only {
            return process.complete_bsd_errno(frame, Errno::Eagain);
        }
        if process.stopping.load(Ordering::Acquire) {
            return process.complete_bsd_errno(frame, Errno::Eintr);
        }
        let hooks = process.wait_leave.zip(process.wait_enter);
        if let Some((leave, _)) = hooks {
            unsafe { leave() };
        }
        {
            let guard = sem.wait_lock.lock().unwrap_or_else(|e| e.into_inner());
            if counter.load(Ordering::Acquire) == 0 && !process.stopping.load(Ordering::Acquire) {
                let _ = sem.cv.wait_timeout(guard, wait_slice);
            }
        }
        if let Some((_, enter)) = hooks {
            unsafe { enter() };
        }
    }
}

pub(super) fn dispatch(process: &Process, frame: &mut TrapFrame, syscall: Syscall) -> bool {
    match syscall {
        Syscall::ShmOpen => dispatch_shm_open(process, frame),
        Syscall::ShmUnlink => dispatch_shm_unlink(process, frame),
        Syscall::SemOpen => dispatch_sem_open(process, frame),
        Syscall::SemClose => dispatch_sem_close(process, frame),
        Syscall::SemUnlink => dispatch_sem_unlink(process, frame),
        Syscall::SemWait => dispatch_sem_wait(process, frame, false),
        Syscall::SemTrywait => dispatch_sem_wait(process, frame, true),
        Syscall::SemPost => dispatch_sem_post(process, frame),
        _ => process.complete_bsd_errno(frame, Errno::Enosys),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe extern "C" fn read(
        context: *const std::ffi::c_void,
        address: u64,
        out: *mut u8,
        size: usize,
    ) -> u32 {
        let memory = &*(context as *const [u8; 512]);
        let Some(end) = (address as usize).checked_add(size) else {
            return 14;
        };
        let Some(bytes) = memory.get(address as usize..end) else {
            return 14;
        };
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, size);
        0
    }

    unsafe extern "C" fn close_fd(_ctx: *const std::ffi::c_void, fd: i32) -> u32 {
        #[cfg(unix)]
        {
            extern "C" {
                fn close(fd: i32) -> i32;
            }
            let _ = close(fd);
        }
        let _ = fd;
        0
    }

    #[test]
    fn posix_shm_and_named_semaphores_work_across_processes() {
        let mut mem = [0u8; 512];
        mem[16..48].copy_from_slice(b"apple.shm.notification_center\0\0\0");
        mem[64..82].copy_from_slice(b"/hm.test.sem.boot\0");

        let mut p1 = Process::new(1, 0, 2);
        p1.copy_in = Some(read);
        p1.close = Some(close_fd);
        p1.host_context = (&mem as *const [u8; 512]).cast();

        let mut p2 = Process::new(2, 1, 2);
        p2.copy_in = Some(read);
        p2.close = Some(close_fd);
        p2.host_context = (&mem as *const [u8; 512]).cast();

        // 1. shm_open(O_CREAT | O_RDWR) in p1, then shm_open(O_RDONLY) in p2, then shm_unlink
        let _ = dispatch(
            &p1,
            &mut TrapFrame {
                arguments: [16, 0, 0, 0, 0, 0, 0, 0],
                ..Default::default()
            },
            Syscall::ShmUnlink,
        );
        let mut open_rw = TrapFrame {
            arguments: [
                16,
                u64::from(DARWIN_O_CREAT | DARWIN_O_RDWR),
                0o644,
                0,
                0,
                0,
                0,
                0,
            ],
            ..Default::default()
        };
        assert!(dispatch(&p1, &mut open_rw, Syscall::ShmOpen));
        assert_eq!(open_rw.nzcv & (1 << 29), 0);
        let fd1 = open_rw.result[0] as u32;
        assert!(fd1 >= 3);

        let mut open_ro = TrapFrame {
            arguments: [16, u64::from(DARWIN_O_RDONLY), 0, 0, 0, 0, 0, 0],
            ..Default::default()
        };
        assert!(dispatch(&p2, &mut open_ro, Syscall::ShmOpen));
        assert_eq!(open_ro.nzcv & (1 << 29), 0);
        let fd2 = open_ro.result[0] as u32;
        assert!(fd2 >= 3);

        let _ = unsafe { p1.files.close(fd1, p1.host_context, close_fd) };
        let _ = unsafe { p2.files.close(fd2, p2.host_context, close_fd) };

        let mut unlink_f = TrapFrame {
            arguments: [16, 0, 0, 0, 0, 0, 0, 0],
            ..Default::default()
        };
        assert!(dispatch(&p1, &mut unlink_f, Syscall::ShmUnlink));
        assert_eq!(unlink_f.result[0], 0);

        // 2. sem_open / sem_trywait / sem_post / sem_wait / sem_close / sem_unlink
        let _ = dispatch(
            &p1,
            &mut TrapFrame {
                arguments: [64, 0, 0, 0, 0, 0, 0, 0],
                ..Default::default()
            },
            Syscall::SemUnlink,
        );
        let mut sem_create = TrapFrame {
            arguments: [
                64,
                u64::from(DARWIN_O_CREAT | DARWIN_O_EXCL),
                0o600,
                0,
                0,
                0,
                0,
                0,
            ],
            ..Default::default()
        };
        assert!(dispatch(&p1, &mut sem_create, Syscall::SemOpen));
        assert_eq!(sem_create.nzcv & (1 << 29), 0);
        let h1 = sem_create.result[0];

        let mut sem_open2 = TrapFrame {
            arguments: [64, 0, 0, 0, 0, 0, 0, 0],
            ..Default::default()
        };
        assert!(dispatch(&p2, &mut sem_open2, Syscall::SemOpen));
        let h2 = sem_open2.result[0];

        let mut try_empty = TrapFrame {
            arguments: [h2, 0, 0, 0, 0, 0, 0, 0],
            ..Default::default()
        };
        assert!(dispatch(&p2, &mut try_empty, Syscall::SemTrywait));
        assert_ne!(try_empty.nzcv & (1 << 29), 0);
        assert_eq!(try_empty.result[0], u64::from(Errno::Eagain.code()));

        let mut post = TrapFrame {
            arguments: [h1, 0, 0, 0, 0, 0, 0, 0],
            ..Default::default()
        };
        assert!(dispatch(&p1, &mut post, Syscall::SemPost));
        assert_eq!(post.nzcv & (1 << 29), 0);

        let mut wait_ok = TrapFrame {
            arguments: [h2, 0, 0, 0, 0, 0, 0, 0],
            ..Default::default()
        };
        assert!(dispatch(&p2, &mut wait_ok, Syscall::SemWait));
        assert_eq!(wait_ok.nzcv & (1 << 29), 0);

        let _ = dispatch(
            &p1,
            &mut TrapFrame {
                arguments: [h1, 0, 0, 0, 0, 0, 0, 0],
                ..Default::default()
            },
            Syscall::SemClose,
        );
        let _ = dispatch(
            &p2,
            &mut TrapFrame {
                arguments: [h2, 0, 0, 0, 0, 0, 0, 0],
                ..Default::default()
            },
            Syscall::SemClose,
        );
        let _ = dispatch(
            &p1,
            &mut TrapFrame {
                arguments: [64, 0, 0, 0, 0, 0, 0, 0],
                ..Default::default()
            },
            Syscall::SemUnlink,
        );
    }
}
