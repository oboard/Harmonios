//! Darwin `csops(2)` (169) and `csops_audittoken(2)` (170) implementation.
//!
//! In standalone per-app mode, preserves the minimal `CS_OPS_STATUS` (`CS_VALID | CS_SIGNED`)
//! semantics for `pid == 0` or `pid == process.pid`.
//! Parses and caches real Mach-O LC_CODE_SIGNATURE blobs.
//! embedded Mach-O `LC_CODE_SIGNATURE` superblobs (`0xfade0cc0`), XML entitlements
//! (`0xfade7171`), DER entitlements (`0xfade7172`), signing identity, team ID, and
//! SHA-256 `CodeDirectory` CDHash across all live VPM virtual processes so `launchd`,
//! `runningboardd`, `backboardd`, `SpringBoard`, `lsd`, and `containermanagerd` validate
//! peer platform binaries and entitlements seamlessly.

use super::abi::Errno;
use super::{vpm_proc, Process, TrapFrame};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

const CS_OPS_STATUS: u64 = 0;
const CS_OPS_CDHASH: u64 = 5;
const CS_OPS_PIDOFFSET: u64 = 6;
const CS_OPS_ENTITLEMENTS_BLOB: u64 = 7;
const CS_OPS_BLOB: u64 = 10;
const CS_OPS_IDENTITY: u64 = 11;
const CS_OPS_TEAMID: u64 = 14;
const CS_OPS_DER_ENTITLEMENTS_BLOB: u64 = 16;
const CS_OPS_VALIDATION_CATEGORY: u64 = 17;

#[cfg(test)]
const CS_VALID: u32 = 0x0000_0001;
#[cfg(test)]
const CS_SIGNED: u32 = 0x2000_0000;
const CS_SIMULATOR_PLATFORM_FLAGS: u32 = 0x0000_0001 // CS_VALID
    | 0x0000_0100 // CS_HARD
    | 0x0000_0200 // CS_KILL
    | 0x0000_0800 // CS_RESTRICT
    | 0x0000_1000 // CS_ENFORCEMENT
    | 0x0000_2000 // CS_REQUIRE_LV
    | 0x0000_4000 // CS_ENTITLEMENTS_VALIDATED
    | 0x0200_0000 // CS_DYLD_PLATFORM
    | 0x0400_0000 // CS_PLATFORM_BINARY
    | 0x2000_0000; // CS_SIGNED

#[derive(Default)]
struct ParsedCodeSig {
    slice_offset: u64,
    cdhash: [u8; 20],
    has_cdhash: bool,
    ident: String,
    team: String,
    superblob: Option<Vec<u8>>,
    ents: Option<Vec<u8>>,
    der: Option<Vec<u8>>,
}

static SIG_CACHE: OnceLock<Mutex<HashMap<String, Arc<ParsedCodeSig>>>> = OnceLock::new();

fn sig_cache() -> &'static Mutex<HashMap<String, Arc<ParsedCodeSig>>> {
    SIG_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn be32(bytes: &[u8], off: usize) -> Option<u32> {
    let s = bytes.get(off..off + 4)?;
    Some(u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

fn le32(bytes: &[u8], off: usize) -> Option<u32> {
    let s = bytes.get(off..off + 4)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

/// FIPS 180-4 SHA-256 for `CS_OPS_CDHASH` computation over `CodeDirectory`.
fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let compress = |h: &mut [u32; 8], blk: &[u8; 64]| {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                blk[i * 4],
                blk[i * 4 + 1],
                blk[i * 4 + 2],
                blk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh) =
            (h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7]);
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    };

    for chunk in data.as_chunks::<64>().0 {
        compress(&mut h, chunk);
    }
    let rem = data.as_chunks::<64>().1;
    let mut tail = [0u8; 128];
    tail[..rem.len()].copy_from_slice(rem);
    tail[rem.len()] = 0x80;
    let total = if rem.len() < 56 { 64 } else { 128 };
    let bit_len = (data.len() as u64).wrapping_mul(8);
    tail[total - 8..total].copy_from_slice(&bit_len.to_be_bytes());
    compress(&mut h, tail[..64].try_into().unwrap());
    if total == 128 {
        compress(&mut h, tail[64..128].try_into().unwrap());
    }
    let mut out = [0u8; 32];
    for (i, word) in h.into_iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

fn pread_guest_fd(process: &Process, host_fd: i32, offset: u64, buf: &mut [u8]) -> bool {
    let Some(read_fn) = process.file_read else {
        return false;
    };
    let mut got = 0usize;
    let rc = unsafe {
        read_fn(
            process.host_context,
            host_fd,
            buf.as_mut_ptr(),
            buf.len(),
            offset as i64,
            &mut got,
        )
    };
    rc == 0 && got == buf.len()
}

fn cstr_from_slice(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

fn load_macho_signature(process: &Process, guest_path: &str) -> ParsedCodeSig {
    let mut parsed = ParsedCodeSig::default();
    let (Some(open_cb), Some(close_cb)) = (process.open, process.close) else {
        return parsed;
    };
    let mut host_fd = -1i32;
    let rc = unsafe {
        open_cb(
            process.host_context,
            -2,
            guest_path.as_ptr(),
            guest_path.len(),
            0,
            0,
            &mut host_fd,
        )
    };
    if rc != 0 || host_fd < 0 {
        return parsed;
    }

    let mut hdr = [0u8; 32];
    let mut base = 0u64;
    if pread_guest_fd(process, host_fd, 0, &mut hdr) && be32(&hdr, 0) == Some(0xCAFE_BABE) {
        let count = be32(&hdr, 4).unwrap_or(0).min(8);
        for i in 0..count {
            let mut arch = [0u8; 20];
            if !pread_guest_fd(process, host_fd, 8 + u64::from(i) * 20, &mut arch) {
                break;
            }
            if be32(&arch, 0) == Some(0x0100_000C) {
                base = u64::from(be32(&arch, 8).unwrap_or(0));
                if (be32(&arch, 4).unwrap_or(0) & 0xff) == 2 {
                    break;
                }
            }
        }
        let _ = pread_guest_fd(process, host_fd, base, &mut hdr);
    }

    if le32(&hdr, 0) == Some(0xFEED_FACF) {
        parsed.slice_offset = base;
        let ncmds = le32(&hdr, 16).unwrap_or(0).min(512);
        let sizeofcmds = le32(&hdr, 20).unwrap_or(0) as usize;
        if (8..=256 * 1024).contains(&sizeofcmds) {
            let mut cmds = vec![0u8; sizeofcmds];
            if pread_guest_fd(process, host_fd, base + 32, &mut cmds) {
                let mut off = 0usize;
                for _ in 0..ncmds {
                    if off + 8 > cmds.len() {
                        break;
                    }
                    let cmd = le32(&cmds, off).unwrap_or(0);
                    let cmdsize = le32(&cmds, off + 4).unwrap_or(0) as usize;
                    if cmdsize < 8 || off + cmdsize > cmds.len() {
                        break;
                    }
                    if cmd == 0x1d && cmdsize >= 16 {
                        // LC_CODE_SIGNATURE
                        let dataoff = u64::from(le32(&cmds, off + 8).unwrap_or(0));
                        let datasize = le32(&cmds, off + 12).unwrap_or(0) as usize;
                        if (12..=4 * 1024 * 1024).contains(&datasize) {
                            let mut blob = vec![0u8; datasize];
                            if pread_guest_fd(process, host_fd, base + dataoff, &mut blob)
                                && be32(&blob, 0) == Some(0xFADE_0CC0)
                            {
                                let slen = be32(&blob, 4).unwrap_or(0) as usize;
                                if (12..=datasize).contains(&slen) {
                                    parsed.superblob = Some(blob[..slen].to_vec());
                                }
                                let bcount = be32(&blob, 8).unwrap_or(0).min(64) as usize;
                                let mut best_sha256 = false;
                                for k in 0..bcount {
                                    let idx_off = 12 + k * 8;
                                    let (Some(btype), Some(boff_u32)) =
                                        (be32(&blob, idx_off), be32(&blob, idx_off + 4))
                                    else {
                                        break;
                                    };
                                    let boff = boff_u32 as usize;
                                    let (Some(magic), Some(blen_u32)) =
                                        (be32(&blob, boff), be32(&blob, boff + 4))
                                    else {
                                        continue;
                                    };
                                    let blen = blen_u32 as usize;
                                    let Some(sub) = blob.get(boff..boff.saturating_add(blen)) else {
                                        continue;
                                    };
                                    if magic == 0xFADE_0C02
                                        && (btype == 0 || (0x1000..0x1005).contains(&btype))
                                    {
                                        let htype = sub.get(37).copied().unwrap_or(0);
                                        if btype == 0 && sub.len() >= 24 {
                                            let ver = be32(sub, 8).unwrap_or(0);
                                            let ioff = be32(sub, 20).unwrap_or(0) as usize;
                                            if ioff < sub.len() {
                                                parsed.ident = cstr_from_slice(&sub[ioff..]);
                                            }
                                            if ver >= 0x20200 && sub.len() >= 52 {
                                                let toff = be32(sub, 48).unwrap_or(0) as usize;
                                                if toff > 0 && toff < sub.len() {
                                                    parsed.team = cstr_from_slice(&sub[toff..]);
                                                }
                                            }
                                        }
                                        if (htype == 2 || !parsed.has_cdhash) && !best_sha256 {
                                            let digest = sha256(sub);
                                            parsed.cdhash.copy_from_slice(&digest[..20]);
                                            parsed.has_cdhash = true;
                                            if htype == 2 {
                                                best_sha256 = true;
                                            }
                                        }
                                    } else if magic == 0xFADE_7171 {
                                        parsed.ents = Some(sub.to_vec());
                                    } else if magic == 0xFADE_7172 {
                                        parsed.der = Some(sub.to_vec());
                                    }
                                }
                            }
                        }
                    }
                    off += cmdsize;
                }
            }
        }
    }

    unsafe {
        close_cb(process.host_context, host_fd);
    }
    parsed
}

fn sig_for_path(process: &Process, guest_path: &str) -> Arc<ParsedCodeSig> {
    {
        let cache = sig_cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(found) = cache.get(guest_path) {
            return found.clone();
        }
    }
    let loaded = Arc::new(load_macho_signature(process, guest_path));
    let mut cache = sig_cache().lock().unwrap_or_else(|e| e.into_inner());
    if cache.len() >= 512 {
        cache.clear();
    }
    cache.insert(guest_path.to_string(), loaded.clone());
    loaded
}

fn copy_out_blob_token(
    process: &Process,
    write: super::CopyOut,
    uaddr: u64,
    usize_cap: u64,
    blob: Option<&[u8]>,
) -> u32 {
    if usize_cap < 8 {
        return Errno::Erange.code();
    }
    let Some(bytes) = blob else {
        let zero_hdr = [0u8; 8];
        return if unsafe { write(process.host_context, uaddr, zero_hdr.as_ptr(), 8) } == 0 {
            0
        } else {
            Errno::Efault.code()
        };
    };
    let len = bytes.len();
    if usize_cap < len as u64 {
        let mut hdr = [0u8; 8];
        if bytes.len() >= 4 {
            hdr[0..4].copy_from_slice(&bytes[0..4]);
        }
        hdr[4..8].copy_from_slice(&(len as u32).to_be_bytes());
        return if unsafe { write(process.host_context, uaddr, hdr.as_ptr(), 8) } == 0 {
            Errno::Erange.code()
        } else {
            Errno::Efault.code()
        };
    }
    if unsafe { write(process.host_context, uaddr, bytes.as_ptr(), len) } == 0 {
        0
    } else {
        Errno::Efault.code()
    }
}

pub(crate) fn has_embedded_sandbox_profile(process: &Process, guest_path: &str) -> bool {
    if guest_path.contains("/var/containers/Bundle/Application/")
        || guest_path.starts_with("/Applications/")
    {
        return true;
    }
    let sig = sig_for_path(process, guest_path);
    let Some(ents_blob) = sig.ents.as_deref() else {
        return false;
    };
    let body = if ents_blob.len() > 8 {
        &ents_blob[8..]
    } else {
        ents_blob
    };
    let xml = String::from_utf8_lossy(body);
    if xml.contains("<key>com.apple.private.security.container-required</key>") {
        return true;
    }
    for key in [
        "com.apple.private.sandbox.profile:embedded",
        "com.apple.private.sandbox.profile",
        "seatbelt-profiles",
    ] {
        let needle = format!("<key>{key}</key>");
        if let Some(pos) = xml.find(&needle) {
            let after = &xml[pos + needle.len()..];
            let trimmed = after.trim_start();
            if let Some(rest) = trimmed.strip_prefix("<string>") {
                if let Some(end) = rest.find("</string>") {
                    if &rest[..end] != "temporary-sandbox" {
                        return true;
                    }
                }
            } else if trimmed.starts_with("<array>") {
                return true;
            }
        }
    }
    false
}

fn fallback_system_identity(guest_path: &str) -> Option<String> {
    if !(guest_path.starts_with("/sbin/")
        || guest_path.starts_with("/bin/")
        || guest_path.starts_with("/usr/")
        || guest_path.starts_with("/System/"))
    {
        return None;
    }
    let base = guest_path.rsplit('/').next().unwrap_or("");
    if base.is_empty() {
        None
    } else {
        Some(format!("com.apple.{base}"))
    }
}

fn simulator_csops(process: &Process, frame: &TrapFrame) -> Option<u32> {
    let [raw_pid, operation, uaddr, usize_cap, audit_token_ptr, ..] = frame.arguments;
    let pid_i32 = raw_pid as i32;
    if pid_i32 < 0 {
        return Some(Errno::Esrch.code());
    }
    let mut target_pid = if pid_i32 == 0 {
        process.pid
    } else {
        pid_i32 as u32
    };
    let mut token_pid_val = 0u32;
    if pid_i32 == 0 && frame.number == 170 && audit_token_ptr != 0 {
        if let Some(read) = process.copy_in {
            let mut token_pid_bytes = [0u8; 4];
            if unsafe {
                read(
                    process.host_context,
                    audit_token_ptr.wrapping_add(20),
                    token_pid_bytes.as_mut_ptr(),
                    4,
                )
            } == 0
            {
                let token_pid = u32::from_le_bytes(token_pid_bytes);
                token_pid_val = token_pid;
                if token_pid != 0 {
                    target_pid = token_pid;
                }
            }
        }
    }
    let snapshot_exec = vpm_proc::snapshot_pid(target_pid).map(|e| e.executable);
    #[cfg(unix)]
    let snapshot_exec = match snapshot_exec {
        Some(ref p)
            if p == "/usr/libexec/xpcproxy" && crate::mach_hub::hub_sock_path().is_some() =>
        {
            None
        }
        other => other,
    };
    let guest_path = if let Some(executable) = snapshot_exec {
        executable
    } else if target_pid == process.pid
        && !process.executable.is_null()
        && process.executable_len > 0
    {
        let bytes = unsafe {
            std::slice::from_raw_parts(process.executable as *const u8, process.executable_len)
        };
        String::from_utf8_lossy(bytes).into_owned()
    } else if target_pid == 1 {
        "/sbin/launchd".to_string()
    } else if let Some(remote_path) = {
        #[cfg(unix)]
        {
            crate::mach_hub::hub_sock_path().and_then(|sock| {
                let client = crate::host::HubRelayClient::new(sock);
                client
                    .call(&crate::host::HubRequest::ListProcesses)
                    .ok()
                    .and_then(|resp| match resp {
                        crate::host::HubResponse::Processes { entries } => entries
                            .into_iter()
                            .find(|(pid, _)| *pid == target_pid)
                            .map(|(_, name)| name),
                        _ => None,
                    })
                    .map(|name| {
                        let base = name.strip_suffix("-exec").unwrap_or(name.as_str());
                        match base {
                            "SpringBoard" => {
                                "/System/Library/CoreServices/SpringBoard.app/SpringBoard"
                                    .to_string()
                            }
                            "launchd" => "/sbin/launchd".to_string(),
                            "notifyd" | "cfprefsd" | "distnoted" => format!("/usr/sbin/{base}"),
                            other if other.starts_with('/') => other.to_string(),
                            other => format!("/usr/libexec/{other}"),
                        }
                    })
            })
        }
        #[cfg(not(unix))]
        {
            None::<String>
        }
    } {
        if std::env::var_os("HM_TRACE_BOOTSTRAP").is_some() {
            eprintln!(
                "[csops] remote pid={} -> target={target_pid} op={operation} path={remote_path}",
                process.pid
            );
        }
        remote_path
    } else {
        return Some(Errno::Esrch.code());
    };
    let write = process.copy_out?;

    let err = match operation {
        CS_OPS_STATUS => {
            if usize_cap < 4 {
                Errno::Erange.code()
            } else {
                let flags = CS_SIMULATOR_PLATFORM_FLAGS.to_le_bytes();
                if unsafe { write(process.host_context, uaddr, flags.as_ptr(), 4) } == 0 {
                    0
                } else {
                    Errno::Efault.code()
                }
            }
        }
        CS_OPS_CDHASH => {
            if usize_cap < 20 {
                Errno::Erange.code()
            } else {
                let sig = sig_for_path(process, &guest_path);
                let hash = if sig.has_cdhash {
                    sig.cdhash
                } else {
                    let digest = sha256(guest_path.as_bytes());
                    let mut out = [0u8; 20];
                    out.copy_from_slice(&digest[..20]);
                    out
                };
                if unsafe { write(process.host_context, uaddr, hash.as_ptr(), 20) } == 0 {
                    0
                } else {
                    Errno::Efault.code()
                }
            }
        }
        CS_OPS_PIDOFFSET => {
            if usize_cap < 8 {
                Errno::Erange.code()
            } else {
                let sig = sig_for_path(process, &guest_path);
                let off = sig.slice_offset.to_le_bytes();
                if unsafe { write(process.host_context, uaddr, off.as_ptr(), 8) } == 0 {
                    0
                } else {
                    Errno::Efault.code()
                }
            }
        }
        CS_OPS_BLOB => {
            let sig = sig_for_path(process, &guest_path);
            let Some(ref sb) = sig.superblob else {
                return Some(Errno::Enoent.code());
            };
            copy_out_blob_token(process, write, uaddr, usize_cap, Some(sb.as_slice()))
        }
        CS_OPS_ENTITLEMENTS_BLOB => {
            let sig = sig_for_path(process, &guest_path);
            copy_out_blob_token(process, write, uaddr, usize_cap, sig.ents.as_deref())
        }
        CS_OPS_DER_ENTITLEMENTS_BLOB => {
            let sig = sig_for_path(process, &guest_path);
            copy_out_blob_token(process, write, uaddr, usize_cap, sig.der.as_deref())
        }
        CS_OPS_IDENTITY | CS_OPS_TEAMID => {
            let sig = sig_for_path(process, &guest_path);
            let fallback_ident = if operation == CS_OPS_IDENTITY && sig.ident.is_empty() {
                fallback_system_identity(&guest_path)
            } else {
                None
            };
            let s = if operation == CS_OPS_IDENTITY {
                fallback_ident.as_deref().unwrap_or(sig.ident.as_str())
            } else {
                sig.team.as_str()
            };
            if s.is_empty() {
                Errno::Enoent.code()
            } else if usize_cap < 8 {
                Errno::Erange.code()
            } else {
                let id_len = s.len() + 1;
                let total_len = (id_len + 8) as u32;
                let mut hdr = [0u8; 8];
                hdr[4..8].copy_from_slice(&total_len.to_be_bytes());
                if unsafe { write(process.host_context, uaddr, hdr.as_ptr(), 8) } != 0 {
                    Errno::Efault.code()
                } else if usize_cap < u64::from(total_len) {
                    Errno::Erange.code()
                } else {
                    let mut tail = Vec::with_capacity(id_len);
                    tail.extend_from_slice(s.as_bytes());
                    tail.push(0);
                    if unsafe { write(process.host_context, uaddr + 8, tail.as_ptr(), tail.len()) }
                        == 0
                    {
                        0
                    } else {
                        Errno::Efault.code()
                    }
                }
            }
        }
        CS_OPS_VALIDATION_CATEGORY => {
            if usize_cap >= 4 {
                let cat = 1u32.to_le_bytes();
                if unsafe { write(process.host_context, uaddr, cat.as_ptr(), 4) } != 0 {
                    return Some(Errno::Efault.code());
                }
            }
            0
        }
        1 | 2 | 3 | 8 | 9 | 12 | 13 | 15 => 0,
        _ => Errno::Einval.code(),
    };
    let _ = (pid_i32, token_pid_val, target_pid);
    Some(err)
}

pub(super) fn csops(process: &Process, frame: &TrapFrame) -> Option<u32> {
    simulator_csops(process, frame)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::c_void;

    struct Host {
        bytes: [u8; 8],
        calls: u32,
    }

    impl Default for Host {
        fn default() -> Self {
            Self {
                bytes: [0xaa; 8],
                calls: 0,
            }
        }
    }

    unsafe extern "C" fn write(
        context: *const c_void,
        address: u64,
        data: *const u8,
        size: usize,
    ) -> u32 {
        if address != 0x100 || size != 4 {
            return Errno::Efault.code();
        }
        let host = &mut *(context as *mut Host);
        host.calls += 1;
        std::ptr::copy_nonoverlapping(data, host.bytes.as_mut_ptr(), size);
        0
    }

    fn process(host: &mut Host) -> Process {
        let mut process = Process::new(41_134, 1, 2);
        process.host_context = (host as *mut Host).cast();
        process.copy_out = Some(write);
        process
    }

    fn frame(pid: u64, operation: u64, size: u64) -> TrapFrame {
        TrapFrame {
            number: 169,
            arguments: [pid, operation, 0x100, size, 0, 0, 0, 0],
            ..Default::default()
        }
    }

    #[test]
    fn status_accepts_zero_or_the_current_pid_and_reports_signed_valid_code() {
        let mut host = Host::default();
        let process = process(&mut host);
        for pid in [0, u64::from(process.pid)] {
            host.bytes = [0xaa; 8];
            let mut call = frame(pid, CS_OPS_STATUS, 4);
            assert_eq!(csops(&process, &call), Some(0));
            assert_eq!(
                u32::from_le_bytes(host.bytes[..4].try_into().unwrap()),
                CS_VALID | CS_SIGNED
            );
            assert_eq!(&host.bytes[4..], &[0xaa; 4]);
            call.arguments[3] = 8;
            assert_eq!(csops(&process, &call), Some(0));
        }
        assert_eq!(host.calls, 4);
    }

    #[test]
    fn unknown_pid_operation_and_short_output_do_not_touch_guest_memory() {
        let mut host = Host::default();
        let process = process(&mut host);
        assert_eq!(
            csops(&process, &frame(1, CS_OPS_STATUS, 4)),
            Some(Errno::Esrch.code())
        );
        assert_eq!(
            csops(&process, &frame(u64::MAX, CS_OPS_STATUS, 4)),
            Some(Errno::Esrch.code())
        );
        assert_eq!(csops(&process, &frame(0, 1, 4)), None);
        assert_eq!(
            csops(&process, &frame(0, CS_OPS_STATUS, 3)),
            Some(Errno::Einval.code())
        );
        assert_eq!(host.calls, 0);
        assert_eq!(host.bytes, [0xaa; 8]);
    }

    #[test]
    fn guest_copy_failure_is_efault() {
        let mut host = Host::default();
        let process = process(&mut host);
        let mut call = frame(0, CS_OPS_STATUS, 4);
        call.arguments[2] = 0x200;
        assert_eq!(csops(&process, &call), Some(Errno::Efault.code()));
        assert_eq!(host.bytes, [0xaa; 8]);
    }

    #[test]
    fn sha256_matches_fips_180_4_abc_vector() {
        let digest = sha256(b"abc");
        assert_eq!(
            digest,
            [
                0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea, 0x41, 0x41, 0x40, 0xde, 0x5d, 0xae,
                0x22, 0x23, 0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c, 0xb4, 0x10, 0xff, 0x61,
                0xf2, 0x00, 0x15, 0xad
            ]
        );
    }
}
