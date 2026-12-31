//! Nonblocking completion and readiness for IPv4/TCP sockets.
//!
//! All multi-FD operations use fixed stack storage and the existing descriptor
//! lease table. Native poll receives only neutral host-FD records and timeout.
use super::{copy_in, copy_out, host_socket, HostGate, Process, TrapFrame};
use crate::vfs::DescriptorLease;
use std::ffi::c_void;

pub const POLLIN: u32 = 0x01;
pub const POLLPRI: u32 = 0x02;
pub const POLLOUT: u32 = 0x04;
pub const POLLERR: u32 = 0x08;
pub const POLLHUP: u32 = 0x10;
pub const POLLNVAL: u32 = 0x20;
// Internal C ABI request/result markers, not Darwin poll flags.
const WANT_TCP_READ_SHUTDOWN: u32 = 0x484d0001;
const TCP_READ_SHUTDOWN: u32 = 1;

const MAX_FDS: usize = 64;
const EFAULT: u32 = 14;
const EINVAL: u32 = 22;
const ENOPROTOOPT: u32 = 42;
const ENOTSUP: u32 = 45;
const ENOSYS: u32 = 78;
const EBADF: u32 = 9;
const EIO: u32 = 5;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct HmNetPollFd {
    pub descriptor: i32,
    pub events: u32,
    pub revents: u32,
    pub reserved: u32,
    pub data: i64,
}

pub type NetSocketError = unsafe extern "C" fn(*const c_void, i32, *mut i32) -> u32;
pub type NetPoll =
    unsafe extern "C" fn(*const c_void, *mut HmNetPollFd, usize, i32, *mut u32) -> u32;

fn lease_descriptor<'a>(process: &'a Process, guest: u32) -> Result<DescriptorLease<'a>, u32> {
    let close = process.close.ok_or(ENOSYS)?;
    process
        .files
        .lease(guest, process.host_context, Some(close))
        .ok_or(EBADF)
}

fn monotonic(process: &Process) -> Result<u64, u32> {
    let clock = process.clock.ok_or(EIO)?;
    let mut now = 0u64;
    if unsafe { clock(process.host_context, 0, &mut now) } != 0 {
        return Err(EIO);
    }
    Ok(now)
}

fn poll_wait(
    process: &Process,
    records: &mut [HmNetPollFd],
    timeout: i32,
    has_invalid: bool,
) -> Result<u32, u32> {
    let callback = process.net_poll.ok_or(ENOSYS)?;
    let mut now = monotonic(process)?;
    let deadline = if timeout < 0 {
        None
    } else {
        Some(
            now.checked_add((timeout as u64).saturating_mul(1_000_000))
                .ok_or(EINVAL)?,
        )
    };
    loop {
        let mut ready = 0u32;
        let _gate = HostGate::new(process);
        let error = unsafe {
            callback(
                process.host_context,
                records.as_mut_ptr(),
                records.len(),
                0,
                &mut ready,
            )
        };
        drop(_gate);
        if error != 0 {
            return Err(error);
        }
        if ready != 0 || has_invalid {
            return Ok(ready);
        }
        if process.stopping.load(std::sync::atomic::Ordering::Acquire) {
            return Err(4);
        }
        if deadline.is_some_and(|deadline| deadline <= now) {
            return Ok(0);
        }
        let (Some(leave), Some(enter)) = (process.wait_leave, process.wait_enter) else {
            return Err(ENOTSUP);
        };
        unsafe { leave() };
        std::thread::sleep(std::time::Duration::from_millis(1));
        unsafe { enter() };
        now = monotonic(process)?;
    }
}

fn getsockopt(process: &Process, frame: &TrapFrame) -> Result<u64, u32> {
    if frame.arguments[1] != 0xffff || frame.arguments[2] != 0x1007 {
        return Err(ENOPROTOOPT);
    }
    let host = host_socket(process, frame.arguments[0])?;
    let length_pointer = frame.arguments[4];
    let mut length_bytes = [0u8; 4];
    copy_in(process, length_pointer, &mut length_bytes)?;
    if u32::from_le_bytes(length_bytes) < 4 {
        return Err(EINVAL);
    }
    let callback = process.net_socket_error.ok_or(ENOSYS)?;
    let mut value = 0i32;
    let _gate = HostGate::new(process);
    let error = unsafe { callback(process.host_context, host.host(), &mut value) };
    drop(_gate);
    if error != 0 {
        return Err(error);
    }
    copy_out(process, frame.arguments[3], &value.to_le_bytes())?;
    copy_out(process, length_pointer, &4u32.to_le_bytes())?;
    Ok(0)
}

fn input_events(events: u32) -> Result<u32, u32> {
    if events & !(POLLIN | POLLPRI | POLLOUT) != 0 {
        return Err(EINVAL);
    }
    Ok(events & (POLLIN | POLLPRI | POLLOUT))
}

fn poll_frames(process: &Process, frame: &TrapFrame) -> Result<u64, u32> {
    let count = frame.arguments[1] as usize;
    if count > MAX_FDS {
        // TODO: support larger poll/select sets with chunked native storage.
        return Err(ENOTSUP);
    }
    let timeout = frame.arguments[2] as u32 as i32;
    if timeout < -1 {
        return Err(EINVAL);
    }
    let address = frame.arguments[0];
    if count != 0 && address == 0 {
        return Err(EFAULT);
    }
    let mut records: [HmNetPollFd; MAX_FDS] = std::array::from_fn(|_| HmNetPollFd {
        descriptor: -1,
        ..Default::default()
    });
    let mut leases: [Option<DescriptorLease>; MAX_FDS] = std::array::from_fn(|_| None);
    let mut invalid = [false; MAX_FDS];
    for (index, record) in records.iter_mut().enumerate().take(count) {
        let mut bytes = [0u8; 8];
        copy_in(process, address + (index * 8) as u64, &mut bytes)?;
        let guest = i32::from_le_bytes(bytes[..4].try_into().unwrap());
        let events = u16::from_le_bytes(bytes[4..6].try_into().unwrap()) as u32;
        if guest < 0 {
            continue;
        }
        record.events = input_events(events)?;
        match lease_descriptor(process, guest as u32) {
            Ok(lease) => {
                record.descriptor = lease.host();
                leases[index] = Some(lease);
            }
            Err(error) if error == EBADF => {
                record.revents = POLLNVAL;
                invalid[index] = true;
            }
            Err(error) => return Err(error),
        }
    }
    let ready = poll_wait(
        process,
        &mut records[..count],
        timeout,
        invalid.iter().any(|value| *value),
    )?;
    for (index, record) in records.iter_mut().enumerate().take(count) {
        if invalid[index] {
            record.revents = POLLNVAL;
        }
    }
    if ready as usize > count {
        return Err(EIO);
    }
    for (index, record) in records.iter().enumerate().take(count) {
        let guest = i32::from_le_bytes({
            let mut bytes = [0u8; 8];
            copy_in(process, address + (index * 8) as u64, &mut bytes)?;
            bytes[..4].try_into().unwrap()
        });
        if guest < 0 {
            continue;
        }
        let mut output = [0u8; 2];
        output.copy_from_slice(&(record.revents as u16).to_le_bytes());
        copy_out(process, address + (index * 8 + 6) as u64, &output)?;
    }
    Ok(u64::from(ready) + invalid.iter().filter(|value| **value).count() as u64)
}

fn read_fd_set(process: &Process, address: u64, words: usize) -> Result<[u32; MAX_FDS / 32], u32> {
    let mut set = [0u32; MAX_FDS / 32];
    if address == 0 {
        return Ok(set);
    }
    for (index, word) in set.iter_mut().enumerate().take(words) {
        let mut bytes = [0u8; 4];
        copy_in(process, address + (index * 4) as u64, &mut bytes)?;
        *word = u32::from_le_bytes(bytes);
    }
    Ok(set)
}

fn select_timeout(process: &Process, address: u64) -> Result<i32, u32> {
    if address == 0 {
        return Ok(-1);
    }
    let mut bytes = [0u8; 16];
    copy_in(process, address, &mut bytes)?;
    let seconds = i64::from_le_bytes(bytes[..8].try_into().unwrap());
    // Darwin user64 timeval is i64 seconds + i32 microseconds + 4-byte padding.
    let microseconds = i32::from_le_bytes(bytes[8..12].try_into().unwrap()) as i64;
    if seconds < 0 || !(0..1_000_000).contains(&microseconds) {
        return Err(EINVAL);
    }
    let millis = (seconds as i128)
        .checked_mul(1000)
        .and_then(|value| value.checked_add((microseconds as i128 + 999) / 1000))
        .ok_or(EINVAL)?;
    if millis > i32::MAX as i128 {
        return Ok(i32::MAX);
    }
    Ok(millis as i32)
}

fn select_frames(process: &Process, frame: &TrapFrame) -> Result<u64, u32> {
    let count = frame.arguments[0] as u32 as i32;
    if count < 0 {
        return Err(EINVAL);
    }
    let count = count as usize;
    if count > MAX_FDS {
        return Err(ENOTSUP);
    }
    let words = count.div_ceil(32);
    let read_set = read_fd_set(process, frame.arguments[1], words)?;
    let write_set = read_fd_set(process, frame.arguments[2], words)?;
    let exceptional = read_fd_set(process, frame.arguments[3], words)?;
    if exceptional.iter().any(|word| *word != 0) {
        // TODO: Darwin exceptional-condition select semantics.
        return Err(ENOTSUP);
    }
    let timeout = select_timeout(process, frame.arguments[4])?;
    let mut records: [HmNetPollFd; MAX_FDS] = std::array::from_fn(|_| HmNetPollFd {
        descriptor: -1,
        ..Default::default()
    });
    let mut leases: [Option<DescriptorLease>; MAX_FDS] = std::array::from_fn(|_| None);
    for (index, record) in records.iter_mut().enumerate().take(count) {
        let bit = 1u32 << (index % 32);
        let read = read_set[index / 32] & bit != 0;
        let write = write_set[index / 32] & bit != 0;
        if !read && !write {
            continue;
        }
        record.events = if read { POLLIN } else { 0 } | if write { POLLOUT } else { 0 };
        let lease = lease_descriptor(process, index as u32)?;
        record.descriptor = lease.host();
        leases[index] = Some(lease);
    }
    let ready = poll_wait(process, &mut records[..count], timeout, false)?;
    if ready as usize > count {
        return Err(EIO);
    }
    let mut output_read = [0u32; MAX_FDS / 32];
    let mut output_write = [0u32; MAX_FDS / 32];
    let mut selected = 0u64;
    for (index, record) in records.iter().enumerate().take(count) {
        let bit = 1u32 << (index % 32);
        let bad = POLLERR | POLLHUP | POLLNVAL;
        if record.revents & (POLLIN | bad) != 0 && read_set[index / 32] & bit != 0 {
            output_read[index / 32] |= bit;
            selected += 1;
        }
        if record.revents & (POLLOUT | bad) != 0 && write_set[index / 32] & bit != 0 {
            output_write[index / 32] |= bit;
            selected += 1;
        }
    }
    for index in 0..words {
        if frame.arguments[1] != 0 {
            copy_out(
                process,
                frame.arguments[1] + (index * 4) as u64,
                &output_read[index].to_le_bytes(),
            )?;
        }
        if frame.arguments[2] != 0 {
            copy_out(
                process,
                frame.arguments[2] + (index * 4) as u64,
                &output_write[index].to_le_bytes(),
            )?;
        }
        if frame.arguments[3] != 0 {
            copy_out(
                process,
                frame.arguments[3] + (index * 4) as u64,
                &0u32.to_le_bytes(),
            )?;
        }
    }
    Ok(selected)
}

pub(super) fn dispatch(
    process: &Process,
    frame: &TrapFrame,
    number: i32,
) -> Option<Result<u64, u32>> {
    match number {
        118 => Some(getsockopt(process, frame)),
        230 => Some(poll_frames(process, frame)),
        93 => Some(select_frames(process, frame)),
        _ => None,
    }
}

pub(crate) fn socket_readiness(
    process: &Process,
    guest: u32,
    events: u32,
) -> Result<(u32, i64, bool), u32> {
    let host_lease = match host_socket(process, guest as u64) {
        Ok(h) => h,
        Err(super::ENOTSOCK) => process
            .files
            .lease(guest, process.host_context, process.close)
            .ok_or(EBADF)?,
        Err(err) => return Err(err),
    };
    let callback = process.net_poll.ok_or(ENOSYS)?;
    let mut record = HmNetPollFd {
        descriptor: host_lease.host(),
        events: input_events(events)?,
        reserved: if events & POLLIN != 0 && host_lease.kind() == crate::vfs::DescriptorKind::Socket {
            WANT_TCP_READ_SHUTDOWN
        } else {
            0
        },
        ..Default::default()
    };
    let mut ready = 0u32;
    let _gate = HostGate::new(process);
    let error = unsafe { callback(process.host_context, &mut record, 1, 0, &mut ready) };
    drop(_gate);
    if error != 0 {
        return Err(error);
    }
    if record.revents & POLLNVAL != 0 {
        return Err(EBADF);
    }
    let read_shutdown = events & POLLIN != 0
        && host_lease.kind() == crate::vfs::DescriptorKind::Socket
        && record.reserved == TCP_READ_SHUTDOWN;
    if ready == 0 && !read_shutdown {
        return Ok((0, 0, false));
    }
    Ok((record.revents, record.data, read_shutdown))
}
