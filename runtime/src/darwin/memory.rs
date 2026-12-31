//! BSD VM operations use the same owned mappings as the Mach VM callbacks.
//! Error/protection translation follows XNU bsd/kern/kern_mman.c:mprotect.
use super::abi::{Errno, KernReturn, ARM64_PAGE_MASK};
use super::{Process, TrapFrame};

const PAGE_MASK: u64 = ARM64_PAGE_MASK; // Current iOS ARM64 guest uses 16 KiB pages.

pub(super) fn protect(process: &Process, frame: &TrapFrame) -> Option<u32> {
    let address = frame.arguments[0];
    let length = frame.arguments[1];
    if address & PAGE_MASK != 0 {
        return Some(Errno::Einval.code()); // mprotect requires an aligned start.
    }
    let Some(length) = length.checked_add(PAGE_MASK).map(|n| n & !PAGE_MASK) else {
        return Some(Errno::Enomem.code()); // address range overflows.
    };
    if address.checked_add(length).is_none() {
        return Some(Errno::Enomem.code());
    }
    // XNU masks other bits away. TRUSTED and STRIP_READ have distinct code
    // signing / execute-only semantics; keep them explicit unsupported calls
    // until this compatibility kernel can implement those semantics.
    let mut protection = frame.arguments[2] as u32 & 0xa7;
    if protection & 0xa0 != 0 {
        return None;
    }
    // The BSD interface adds read permission for write or execute requests.
    if protection & 6 != 0 {
        protection |= 1;
    }
    if length == 0 {
        return Some(0);
    }
    let callback = process.vm_protect?;
    let result = unsafe { callback(process.host_context, address, length, 0, protection) };
    Some(match KernReturn::from_raw(result) {
        Some(KernReturn::Success) => 0,
        Some(KernReturn::InvalidAddress) => Errno::Enomem.code(),
        Some(KernReturn::ProtectionFailure) => Errno::Eacces.code(),
        _ => Errno::Einval.code(), // Other Mach failures -> EINVAL
    })
}

const MAP_SHARED: u32 = 0x0001;
const MAP_PRIVATE: u32 = 0x0002;
const MAP_FIXED: u32 = 0x0010;
const MAP_NORESERVE: u32 = 0x0040;
const MAP_NOCACHE: u32 = 0x0400;
const MAP_ANON: u32 = 0x1000;
const MAP_RESILIENT_CODESIGN: u32 = 0x2000;
const MAP_RESILIENT_MEDIA: u32 = 0x4000;
const MAP_UNIX03: u32 = 0x40000;
const MAP_TPRO: u32 = 0x80000;
const VM_FLAGS_ANYWHERE: u32 = 1;
const VM_FLAGS_OVERWRITE: u32 = 0x4000;
const MAX_MAPPING: u64 = 1 << 30;

fn mach_map_error(result: u32) -> u32 {
    match KernReturn::from_raw(result) {
        Some(KernReturn::Success) => 0,
        Some(KernReturn::InvalidAddress | KernReturn::NoSpace) => Errno::Enomem.code(),
        Some(KernReturn::ProtectionFailure) => Errno::Eacces.code(),
        Some(KernReturn::InvalidArgument) => Errno::Einval.code(),
        Some(KernReturn::NotSupported) => Errno::Enotsup.code(),
        _ => Errno::Eio.code(), // preserve failure instead of inventing success
    }
}

/// Darwin arm64 `mmap(addr, len, prot, flags, fd, offset)`.
///
/// Executable memory remains reserved for signed AOT images. Anonymous
/// mappings (both MAP_PRIVATE and MAP_SHARED, including ImageIO/CoreGraphics
/// purgeable image backing stores) use the existing VM callback; file-backed
/// mappings resolve only a guest-owned descriptor and ask the native layer for
/// a private or read-only shared host mapping. Fixed mappings, shared writable
/// files and JIT requests stay explicit unsupported calls.
pub(super) fn mmap(process: &Process, frame: &TrapFrame) -> Option<Result<u64, u32>> {
    let a = frame.arguments;
    let size = a[1];
    let protection = a[2] as u32;
    let flags = a[3] as u32;
    let descriptor = a[4] as u32;
    let offset = a[5];
    if size == 0 {
        return Some(Err(Errno::Einval.code()));
    }
    if size > MAX_MAPPING {
        return Some(Err(Errno::Enomem.code()));
    }
    if protection & !7 != 0 {
        return Some(Err(Errno::Einval.code()));
    }
    if protection & 4 != 0 || flags & MAP_FIXED != 0 {
        // Non-executable anonymous MAP_FIXED (e.g. Boehm GC GC_unmap/GC_remap
        // replacing subranges with PROT_NONE or fresh zero pages) delegates to
        // vm_map with VM_FLAGS_OVERWRITE, which validates the range is owned by
        // the guest before overwriting it.
        if protection & 4 == 0 && flags & MAP_ANON != 0 {
            let sharing = flags & 3;
            if sharing != MAP_PRIVATE && sharing != MAP_SHARED {
                return Some(Err(Errno::Einval.code()));
            }
            let allowed = MAP_SHARED
                | MAP_PRIVATE
                | MAP_FIXED
                | MAP_NORESERVE
                | MAP_NOCACHE
                | MAP_ANON
                | MAP_RESILIENT_CODESIGN
                | MAP_RESILIENT_MEDIA
                | MAP_UNIX03
                | MAP_TPRO;
            if flags & !allowed != 0 {
                return Some(Err(Errno::Enotsup.code()));
            }
            let mut address = a[0];
            if address == 0 || address & PAGE_MASK != 0 {
                return Some(Err(Errno::Einval.code()));
            }
            let Some(map) = process.vm_map else {
                return Some(Err(Errno::Enotsup.code()));
            };
            let result = unsafe {
                map(
                    process.host_context,
                    &mut address,
                    size,
                    PAGE_MASK,
                    VM_FLAGS_OVERWRITE,
                    protection,
                )
            };
            let error = mach_map_error(result);
            return Some(if error == 0 { Ok(address) } else { Err(error) });
        }
        // On desktop macOS, allow non-executable `MAP_SHARED | MAP_FIXED` file
        // mappings (e.g. `iconservicesagent` remapping its `store.index.tmp`
        // buffer onto the backing file). Keep `MAP_PRIVATE | MAP_FIXED` routed
        // through `aot_map_file` so `dyld` image loading stays unchanged.
        #[cfg(target_os = "macos")]
        if protection & 4 == 0
            && flags & MAP_FIXED != 0
            && flags & MAP_ANON == 0
            && (flags & 3) == MAP_SHARED
        {
            let sharing = MAP_SHARED;
            let allowed = MAP_SHARED
                | MAP_PRIVATE
                | MAP_FIXED
                | MAP_NORESERVE
                | MAP_NOCACHE
                | MAP_RESILIENT_CODESIGN
                | MAP_RESILIENT_MEDIA
                | MAP_UNIX03
                | MAP_TPRO;
            if flags & !allowed != 0 {
                return Some(Err(Errno::Enotsup.code()));
            }
            let mut address = a[0];
            if address == 0 || address & PAGE_MASK != 0 {
                return Some(Err(Errno::Einval.code()));
            }
            let Some(host_fd) = process.files.host(descriptor) else {
                return Some(Err(Errno::Ebadf.code()));
            };
            let Some(map_file) = process.map_file else {
                return Some(Err(Errno::Enotsup.code()));
            };
            let error = unsafe {
                map_file(
                    process.host_context,
                    &mut address,
                    size,
                    protection,
                    sharing | MAP_FIXED,
                    host_fd,
                    offset,
                )
            };
            return Some(if error == 0 { Ok(address) } else { Err(error) });
        }
        // No executable mmap is performed here. The native callback may only
        // identify an existing immutable mapping from the signed HAP.
        let allowed = MAP_PRIVATE
            | MAP_FIXED
            | MAP_NORESERVE
            | MAP_NOCACHE
            | MAP_RESILIENT_CODESIGN
            | MAP_UNIX03
            | MAP_TPRO;
        if flags & !allowed != 0 || flags & 3 != MAP_PRIVATE || protection & 6 == 6 {
            return Some(Err(Errno::Enotsup.code()));
        }
        let Some(host_fd) = process.files.host(descriptor) else {
            return Some(Err(Errno::Ebadf.code()));
        };
        let Some(map) = process.aot_map_file else {
            return Some(Err(Errno::Enotsup.code()));
        };
        let mut address = a[0];
        let error = unsafe {
            map(
                process.host_context,
                &mut address,
                size,
                protection,
                flags,
                host_fd,
                offset,
            )
        };
        return Some(if error == 0 { Ok(address) } else { Err(error) });
    }
    let sharing = flags & 3;
    if sharing != MAP_PRIVATE && sharing != MAP_SHARED {
        return Some(Err(Errno::Einval.code()));
    }
    // Both MAP_PRIVATE and MAP_SHARED (including writable SQLite WAL -shm
    // mappings on sandbox-validated VFS descriptors) are allowed as long as
    // PROT_EXEC is excluded (enforced above).
    let allowed = MAP_SHARED
        | MAP_PRIVATE
        | MAP_NORESERVE
        | MAP_NOCACHE
        | MAP_ANON
        | MAP_RESILIENT_CODESIGN
        | MAP_RESILIENT_MEDIA
        | MAP_UNIX03;
    if flags & !allowed != 0 {
        return Some(Err(Errno::Enotsup.code()));
    }

    let mut address = a[0];
    if flags & MAP_ANON != 0 {
        let Some(map) = process.vm_map else {
            return Some(Err(Errno::Enotsup.code()));
        };
        let mut vm_flags = VM_FLAGS_ANYWHERE;
        // On Darwin, MAP_ANON encodes VM_MAKE_TAG(tag) | VM_FLAGS_* in fd
        // (e.g. ImageIO passes 0x46000002 = VM_MEMORY_IMAGEIO | VM_FLAGS_PURGABLE).
        if descriptor != u32::MAX && descriptor & 2 != 0 {
            vm_flags |= 2;
        }
        let result = unsafe {
            map(
                process.host_context,
                &mut address,
                size,
                PAGE_MASK,
                vm_flags,
                protection,
            )
        };
        let error = mach_map_error(result);
        return Some(if error == 0 { Ok(address) } else { Err(error) });
    }

    // A file-backed call must reference a descriptor already known to the VFS.
    // A raw host fd supplied by the guest is never accepted.
    let Some(host_fd) = process.files.host(descriptor) else {
        return Some(Err(Errno::Ebadf.code()));
    };
    let Some(map_file) = process.map_file else {
        return Some(Err(Errno::Enotsup.code()));
    };
    let error = unsafe {
        map_file(
            process.host_context,
            &mut address,
            size,
            protection,
            sharing,
            host_fd,
            offset,
        )
    };
    Some(if error == 0 { Ok(address) } else { Err(error) })
}

pub(super) fn unmap(process: &Process, frame: &TrapFrame) -> Option<u32> {
    let address = frame.arguments[0];
    let length = frame.arguments[1];
    if address & PAGE_MASK != 0 || length == 0 {
        return Some(Errno::Einval.code()); // Darwin requires a non-empty page-aligned range.
    }
    let Some(length) = length.checked_add(PAGE_MASK).map(|n| n & !PAGE_MASK) else {
        return Some(Errno::Enomem.code()); // address range overflows.
    };
    if address.checked_add(length).is_none() {
        return Some(Errno::Enomem.code());
    }
    let callback = process.vm_deallocate?;
    let result = unsafe { callback(process.host_context, address, length) };
    Some(match KernReturn::from_raw(result) {
        Some(KernReturn::Success) => 0,
        Some(KernReturn::InvalidAddress) => Errno::Enomem.code(),
        Some(KernReturn::ProtectionFailure) => Errno::Eacces.code(),
        _ => Errno::Einval.code(), // Other Mach failures -> EINVAL
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::c_void;

    #[derive(Default)]
    struct Host {
        calls: u32,
        address: u64,
        size: u64,
        protection: u32,
        result: u32,
    }

    unsafe extern "C" fn protect(
        context: *const c_void,
        address: u64,
        size: u64,
        set_maximum: u32,
        protection: u32,
    ) -> u32 {
        let host = &mut *(context as *mut Host);
        assert_eq!(set_maximum, 0);
        host.calls += 1;
        host.address = address;
        host.size = size;
        host.protection = protection;
        host.result
    }

    fn process(host: &mut Host) -> Process {
        let mut process = Process::new(1, 0, 2);
        process.host_context = (host as *mut Host).cast();
        process.vm_protect = Some(protect);
        process
    }

    fn frame(address: u64, length: u64, protection: u64) -> TrapFrame {
        TrapFrame {
            number: 74,
            arguments: [address, length, protection, 0, 0, 0, 0, 0],
            nzcv: 0xf000_0000,
            ..Default::default()
        }
    }

    #[test]
    fn bsd_protection_rounds_length_and_routes_owned_mapping_transitions() {
        let mut host = Host::default();
        let process = process(&mut host);
        let mut frame = frame(0x1_0000_0000, 0x4001, 2);
        assert!(process.dispatch(&mut frame));
        assert_eq!(frame.result, [0, 0]);
        assert_eq!(frame.nzcv, 0xd000_0000);
        assert_eq!(host.address, 0x1_0000_0000);
        assert_eq!(host.size, 0x8000);
        assert_eq!(host.protection, 3); // write implies read
        frame.arguments[2] = 1;
        assert!(process.dispatch(&mut frame));
        assert_eq!(host.protection, 1);
        frame.arguments[2] = 0;
        assert!(process.dispatch(&mut frame));
        assert_eq!(host.protection, 0);
        assert_eq!(host.calls, 3);
    }

    #[test]
    fn malformed_ranges_do_not_reach_the_host_callback() {
        let mut host = Host::default();
        let process = process(&mut host);
        for (address, length, error) in [
            (1, 0x4000, 22),
            (1, 0, 22),
            (0x4000, u64::MAX, 12),
            (!PAGE_MASK, 0x4000, 12),
        ] {
            let mut frame = frame(address, length, 1);
            assert!(process.dispatch(&mut frame));
            assert_eq!(frame.result, [error, 0]);
            assert_eq!(frame.nzcv, 0xf000_0000);
        }
        assert_eq!(host.calls, 0);
        assert_eq!(super::protect(&process, &frame(0, 0, 0)), Some(0));
        assert_eq!(host.calls, 0);
    }

    #[test]
    fn mach_failures_become_bsd_errno_and_maximum_permissions_are_not_bypassed() {
        for (result, error) in [(1, 12), (2, 13), (4, 22), (46, 22)] {
            let mut host = Host {
                result,
                ..Default::default()
            };
            let process = process(&mut host);
            let mut frame = frame(0x4000, 0x4000, 4);
            assert!(process.dispatch(&mut frame));
            assert_eq!(host.protection, 5); // execute implies read
            assert_eq!(frame.result, [error, 0]);
            assert_ne!(frame.nzcv & super::super::CARRY, 0);
        }
    }

    #[test]
    fn code_signing_and_execute_only_requests_remain_explicitly_unsupported() {
        let mut host = Host::default();
        let process = process(&mut host);
        for protection in [0x20, 0x25, 0x84] {
            let mut frame = frame(0x4000, 0x4000, protection);
            assert!(!process.dispatch(&mut frame));
            assert_eq!(frame.result, [78, 0]);
        }
        assert_eq!(host.calls, 0);
        let mut frame = frame(0x4000, 0x4000, 0x41);
        assert!(process.dispatch(&mut frame));
        assert_eq!(host.protection, 1); // unknown flag stripped as in XNU
    }

    #[derive(Default)]
    struct MappingHost {
        map_calls: u32,
        file_calls: u32,
        size: u64,
        mask: u64,
        flags: u32,
        protection: u32,
        host_fd: i32,
        offset: u64,
        map_error: u32,
        file_error: u32,
    }

    unsafe extern "C" fn vm_map(
        context: *const c_void,
        address: *mut u64,
        size: u64,
        mask: u64,
        flags: u32,
        protection: u32,
    ) -> u32 {
        let host = &mut *(context as *mut MappingHost);
        host.map_calls += 1;
        host.size = size;
        host.mask = mask;
        host.flags = flags;
        host.protection = protection;
        if host.map_error == 0 {
            *address = 0x7000_0000;
        }
        host.map_error
    }

    unsafe extern "C" fn map_file(
        context: *const c_void,
        address: *mut u64,
        size: u64,
        protection: u32,
        flags: u32,
        host_fd: i32,
        offset: u64,
    ) -> u32 {
        let host = &mut *(context as *mut MappingHost);
        host.flags = flags;
        host.file_calls += 1;
        host.size = size;
        host.protection = protection;
        host.host_fd = host_fd;
        host.offset = offset;
        if host.file_error == 0 {
            *address = 0x7100_0000;
        }
        host.file_error
    }

    fn mmap_frame(
        address: u64,
        size: u64,
        protection: u64,
        flags: u64,
        fd: u64,
        offset: u64,
    ) -> TrapFrame {
        TrapFrame {
            number: 197,
            arguments: [address, size, protection, flags, fd, offset, 0, 0],
            nzcv: 0xf000_0000,
            ..Default::default()
        }
    }

    #[test]
    fn file_mmap_resolves_only_guest_owned_descriptors_and_preserves_offset() {
        let mut host = MappingHost::default();
        let mut process = Process::new(1, 0, 2);
        process.host_context = (&mut host as *mut MappingHost).cast();
        process.map_file = Some(map_file);
        let guest = process.files.insert(91).unwrap();
        assert_eq!(guest, 3);
        let mut frame = mmap_frame(0, 0x92000, 1, 0x40002, guest as u64, 0x8000);
        assert!(process.dispatch(&mut frame));
        assert_eq!(frame.result, [0x7100_0000, 0]);
        assert_eq!(frame.nzcv & super::super::CARRY, 0);
        assert_eq!((host.map_calls, host.file_calls), (0, 1));
        assert_eq!(
            (host.size, host.protection, host.host_fd, host.offset),
            (0x92000, 1, 91, 0x8000)
        );
        let mut shared = mmap_frame(0, 0x4000, 1, 1, guest as u64, 0);
        assert!(process.dispatch(&mut shared));
        assert_eq!(shared.result, [0x7100_0000, 0]);
        assert_eq!(host.flags, MAP_SHARED);
        let mut writable = mmap_frame(0, 0x4000, 3, 1, guest as u64, 0);
        assert!(process.dispatch(&mut writable));
        assert_eq!(writable.result, [0x7100_0000, 0]);
        assert_eq!(host.protection, 3);
        assert_eq!(host.flags, MAP_SHARED);
    }

    unsafe extern "C" fn aot_map_file(
        context: *const c_void,
        address: *mut u64,
        size: u64,
        protection: u32,
        flags: u32,
        host_fd: i32,
        offset: u64,
    ) -> u32 {
        let host = &mut *(context as *mut MappingHost);
        host.flags = flags;
        map_file(context, address, size, protection, flags, host_fd, offset)
    }

    #[test]
    fn signed_aot_mapping_requires_owned_file_and_preserves_validation_errors() {
        let mut host = MappingHost::default();
        let mut process = Process::new(1, 0, 2);
        process.host_context = (&mut host as *mut MappingHost).cast();
        process.aot_map_file = Some(aot_map_file);
        let guest = process.files.insert(91).unwrap();
        let mut frame = mmap_frame(0x71000000, 0xc000, 5, 0x12, guest as u64, 0);
        assert!(process.dispatch(&mut frame));
        assert_eq!(frame.result, [0x71000000, 0]);
        assert_eq!((host.flags, host.protection, host.host_fd), (0x12, 5, 91));
        host.file_error = 45;
        assert!(process.dispatch(&mut frame));
        assert_eq!(frame.result, [45, 0]);
        assert_ne!(frame.nzcv & super::super::CARRY, 0);
        let calls = host.file_calls;
        for (protection, flags, fd, error) in [
            (7, 0x12, guest as u64, 45),
            (5, 0x11, guest as u64, 45),
            (5, 0x1012, guest as u64, 45),
            (5, 0x12, 91, 9),
        ] {
            let mut rejected = mmap_frame(0x71000000, 0xc000, protection, flags, fd, 0);
            assert!(process.dispatch(&mut rejected));
            assert_eq!(rejected.result, [error, 0]);
        }
        assert_eq!(host.file_calls, calls);
    }

    #[test]
    fn anonymous_mmap_routes_through_the_existing_guest_vm_allocator() {
        let mut host = MappingHost::default();
        let mut process = Process::new(1, 0, 2);
        process.host_context = (&mut host as *mut MappingHost).cast();
        process.vm_map = Some(vm_map);
        let mut frame = mmap_frame(0, 0x4001, 3, 0x1002, 0, 0);
        assert!(process.dispatch(&mut frame));
        assert_eq!(frame.result, [0x7000_0000, 0]);
        assert_eq!((host.map_calls, host.file_calls), (1, 0));
        assert_eq!(
            (host.size, host.mask, host.flags, host.protection),
            (0x4001, PAGE_MASK, VM_FLAGS_ANYWHERE, 3)
        );
    }

    #[test]
    fn shared_anonymous_mmap_supports_imageio_purgeable_buffers() {
        let mut host = MappingHost::default();
        let mut process = Process::new(1, 0, 2);
        process.host_context = (&mut host as *mut MappingHost).cast();
        process.vm_map = Some(vm_map);
        let mut frame = mmap_frame(0, 0x8000, 3, 0x41001, 0x4600_0002, 0);
        assert!(process.dispatch(&mut frame));
        assert_eq!(frame.result, [0x7000_0000, 0]);
        assert_eq!((host.map_calls, host.file_calls), (1, 0));
        assert_eq!(
            (host.size, host.mask, host.flags, host.protection),
            (0x8000, PAGE_MASK, VM_FLAGS_ANYWHERE | 2, 3)
        );
    }

    #[test]
    fn anonymous_fixed_mmap_routes_through_vm_map_overwrite() {
        let mut host = MappingHost::default();
        let mut process = Process::new(1, 0, 2);
        process.host_context = (&mut host as *mut MappingHost).cast();
        process.vm_map = Some(vm_map);
        let mut frame = mmap_frame(0x7001_0000, 0x1_0000, 0, 0x1012, u32::MAX as u64, 0);
        assert!(process.dispatch(&mut frame));
        assert_eq!(frame.result, [0x7000_0000, 0]);
        assert_eq!((host.map_calls, host.file_calls), (1, 0));
        assert_eq!(
            (host.size, host.mask, host.flags, host.protection),
            (0x1_0000, PAGE_MASK, VM_FLAGS_OVERWRITE, 0)
        );
    }

    #[test]
    fn mmap_rejects_executable_shared_fixed_and_unknown_guest_descriptors() {
        let mut host = MappingHost::default();
        let mut process = Process::new(1, 0, 2);
        process.host_context = (&mut host as *mut MappingHost).cast();
        process.map_file = Some(map_file);
        process.vm_map = Some(vm_map);
        for (protection, flags, fd, error) in [
            (5, 0x1002, 0, 45),
            (3, 0x0001, 99, 9),
            (1, 0x1012, 0, 22), // MAP_FIXED | MAP_ANON with addr=0 -> EINVAL
            (5, 0x1012, 0, 45), // PROT_EXEC | MAP_FIXED | MAP_ANON -> ENOTSUP
            (1, 0x40002, 99, 9),
            (1, 0x20000002, 3, 45),
        ] {
            let mut frame = mmap_frame(0, 0x4000, protection, flags, fd, 0);
            assert!(
                process.dispatch(&mut frame),
                "mmap case prot={protection:#x} flags={flags:#x} fd={fd} returned no result"
            );
            assert_eq!(frame.result, [error, 0]);
            assert_ne!(frame.nzcv & super::super::CARRY, 0);
        }
        let mut frame = mmap_frame(0, 0x4000, 1, 0x1002, 0, 0);
        frame.arguments[1] = (1 << 30) + 1;
        assert!(process.dispatch(&mut frame));
        assert_eq!(frame.result, [12, 0]);
        assert_eq!((host.map_calls, host.file_calls), (0, 0));
    }

    #[test]
    fn mmap_propagates_kernel_and_host_mapping_failures() {
        let mut host = MappingHost {
            map_error: 2,
            file_error: 45,
            ..Default::default()
        };
        let mut process = Process::new(1, 0, 2);
        process.host_context = (&mut host as *mut MappingHost).cast();
        process.vm_map = Some(vm_map);
        let mut frame = mmap_frame(0, 0x4000, 1, 0x1002, 0, 0);
        assert!(process.dispatch(&mut frame));
        assert_eq!(frame.result, [13, 0]);
        assert_ne!(frame.nzcv & super::super::CARRY, 0);

        process.map_file = Some(map_file);
        let guest = process.files.insert(91).unwrap();
        let mut frame = mmap_frame(0, 0x4000, 1, 0x40002, guest as u64, 0);
        assert!(process.dispatch(&mut frame));
        assert_eq!(frame.result, [45, 0]);
        assert_ne!(frame.nzcv & super::super::CARRY, 0);
    }

    #[derive(Default)]
    struct DeallocationHost {
        calls: u32,
        address: u64,
        size: u64,
        result: u32,
    }

    unsafe extern "C" fn deallocate(context: *const c_void, address: u64, size: u64) -> u32 {
        let host = &mut *(context as *mut DeallocationHost);
        host.calls += 1;
        host.address = address;
        host.size = size;
        host.result
    }

    fn deallocation_frame(address: u64, length: u64) -> TrapFrame {
        TrapFrame {
            number: 73,
            arguments: [address, length, 0, 0, 0, 0, 0, 0],
            nzcv: 0xf000_0000,
            ..Default::default()
        }
    }

    #[test]
    fn munmap_rounds_the_range_and_delegates_only_to_owned_vm() {
        let mut host = DeallocationHost::default();
        let mut process = Process::new(1, 0, 2);
        process.host_context = (&mut host as *mut DeallocationHost).cast();
        process.vm_deallocate = Some(deallocate);
        let mut frame = deallocation_frame(0x1_0000, 0x4001);
        assert!(process.dispatch(&mut frame));
        assert_eq!(frame.result, [0, 0]);
        assert_eq!(frame.nzcv, 0xd000_0000);
        assert_eq!((host.calls, host.address, host.size), (1, 0x1_0000, 0x8000));
    }

    #[test]
    fn munmap_rejects_invalid_ranges_without_touching_the_callback() {
        let mut host = DeallocationHost::default();
        let mut process = Process::new(1, 0, 2);
        process.host_context = (&mut host as *mut DeallocationHost).cast();
        process.vm_deallocate = Some(deallocate);
        for (address, length, error) in [
            (1, 0x4000, 22),
            (0x4000, 0, 22),
            (0x4000, u64::MAX, 12),
            (!PAGE_MASK, 0x4000, 12),
        ] {
            let mut frame = deallocation_frame(address, length);
            assert!(process.dispatch(&mut frame));
            assert_eq!(frame.result, [error, 0]);
            assert_ne!(frame.nzcv & super::super::CARRY, 0);
        }
        assert_eq!(host.calls, 0);
    }

    #[test]
    fn munmap_preserves_kernel_failures_and_never_reclaims_signed_code() {
        for (result, error) in [(1, 12), (2, 13), (3, 22), (4, 22), (46, 22)] {
            let mut host = DeallocationHost {
                result,
                ..Default::default()
            };
            let mut process = Process::new(1, 0, 2);
            process.host_context = (&mut host as *mut DeallocationHost).cast();
            process.vm_deallocate = Some(deallocate);
            let mut frame = deallocation_frame(0x4000, 0x4000);
            assert!(process.dispatch(&mut frame));
            assert_eq!(host.calls, 1);
            assert_eq!(frame.result, [error, 0]);
            assert_ne!(frame.nzcv & super::super::CARRY, 0);
        }
    }
}
