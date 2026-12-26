//! AArch64 ELF64 (`ET_DYN`) shared library generator for HarmonyOS.
//!
//! Replaces `clang` + `ld.lld` + `llvm-nm` for both:
//! 1. Per-application AOT target libraries (`libhm_target_<module>.so`) exporting
//!    `hm_target_descriptor_v1` and `hm_target_register_v1`.
//! 2. Shared iOS cache libraries (`libhm_ioscache.so`) exporting
//!    `hm_ios_cache_descriptor`, `hm_ios_cache_descriptor_end`,
//!    `hm_ios_cache_data`, `hm_ios_cache_data_end`, and `hm_ios_cache_base`.

use super::Result;
use std::fs::File;
use std::io::{BufWriter, Read, Write};
use std::path::Path;

const PAGE_4K: u64 = 0x1000;
const PAGE_16K: u64 = 0x4000;

// ELF64 constants
const ET_DYN: u16 = 3;
const EM_AARCH64: u16 = 183;
const EV_CURRENT: u32 = 1;

const PT_LOAD: u32 = 1;
const PT_DYNAMIC: u32 = 2;
const PT_NOTE: u32 = 4;
const PT_PHDR: u32 = 6;
const PT_GNU_STACK: u32 = 0x6474_e551;
const PT_GNU_RELRO: u32 = 0x6474_e552;

const PF_X: u32 = 1;
const PF_W: u32 = 2;
const PF_R: u32 = 4;

const SHT_NULL: u32 = 0;
const SHT_PROGBITS: u32 = 1;
const SHT_STRTAB: u32 = 3;
const SHT_RELA: u32 = 4;
const SHT_HASH: u32 = 5;
const SHT_DYNAMIC: u32 = 6;
const SHT_NOTE: u32 = 7;
const SHT_NOBITS: u32 = 8;
const SHT_DYNSYM: u32 = 11;
const SHT_GNU_HASH: u32 = 0x6fff_fff6;

const SHF_WRITE: u64 = 1;
const SHF_ALLOC: u64 = 2;
const SHF_EXECINSTR: u64 = 4;

const DT_NULL: u64 = 0;
const DT_NEEDED: u64 = 1;
const DT_HASH: u64 = 4;
const DT_STRTAB: u64 = 5;
const DT_SYMTAB: u64 = 6;
const DT_RELA: u64 = 7;
const DT_RELASZ: u64 = 8;
const DT_RELAENT: u64 = 9;
const DT_STRSZ: u64 = 10;
const DT_SYMENT: u64 = 11;
const DT_SONAME: u64 = 14;
const DT_FLAGS: u64 = 30;
const DT_GNU_HASH: u64 = 0x6fff_fef5;
const DT_RELACOUNT: u64 = 0x6fff_fff9;
const DT_FLAGS_1: u64 = 0x6fff_fffb;

const DF_BIND_NOW: u64 = 0x8;
const DF_1_NOW: u64 = 0x1;

const R_AARCH64_GLOB_DAT: u32 = 1025;
const R_AARCH64_RELATIVE: u32 = 1027;

const STB_GLOBAL: u8 = 1;
const STT_OBJECT: u8 = 1;
const STT_FUNC: u8 = 2;
const SHN_UNDEF: u16 = 0;

const HM_TARGET_DESCRIPTOR_ABI_VERSION: u32 = 1;
const HM_TARGET_DESCRIPTOR_SIZE: u32 = 272;

/// Exact 28-byte `.note.ohos.ident` emitted by OpenHarmony LLVM/BiSheng.
const OHOS_IDENT_NOTE: [u8; 28] = [
    0x0c, 0x00, 0x00, 0x00, // namesz = 12
    0x04, 0x00, 0x00, 0x00, // descsz = 4
    0x01, 0x00, 0x00, 0x00, // type = 1
    b'O', b'H', b'O', b'S', 0, 0, 0, 0, 0, 0, 0, 0, // name = "OHOS\0..."
    0x01, 0x00, 0x00, 0x00, // desc = 1
];

#[derive(Clone, Debug)]
pub struct TargetSegmentData {
    pub offset: u64,
    pub vm_size: u64,
    /// Darwin protection bits: 1=R, 2=W, 4=X
    pub protection: u64,
    /// Raw file bytes (length <= vm_size, zero-padded to vm_size).
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct EmbeddedDylibSegmentData {
    pub vm_offset: u64,
    pub vm_size: u64,
    pub file_offset: u64,
    pub file_size: u64,
    /// Darwin protection bits: 1=R, 2=W, 4=X
    pub protection: u32,
    /// Raw file bytes (length <= vm_size, zero-padded to vm_size).
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct EmbeddedDylibData {
    pub relative_path: String,
    pub span: u64,
    pub file_size: u64,
    pub slice_offset: u64,
    pub signature_offset: u32,
    pub signature_size: u32,
    pub code_end: u64,
    pub segments: Vec<EmbeddedDylibSegmentData>,
}

#[derive(Clone, Debug)]
pub struct CacheOverlayData {
    /// Offset from `dyld_shared_cache` preferred base (16 KiB aligned).
    pub cache_offset: u64,
    /// PAC-stripped + TLS/syscall-rewritten executable bytes (16 KiB aligned length).
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct TargetElfInput {
    pub span: u64,
    pub entry_offset: u64,
    pub entry_original_word: u32,
    pub entry_replay_kind: u32,
    pub entry_witness_installed: u32,
    pub entry_witness_instruction: u32,
    pub swift_vwt_address_brk: u32,
    pub segments: Vec<TargetSegmentData>,
    pub swift_vwt_address_sites: Vec<(u64, u64, u32, u32)>,
    pub swift_local_types: Vec<(u64, u64, u64)>,
    pub swift_local_conformances: Vec<(u64, u64, u64)>,
    pub swift_value_witness_loads: Vec<(u64, u32, u32)>,
    pub swift_opaques: Vec<(u64, u64, u64)>,
    pub swift_witnesses: Vec<(u64, u64, u64)>,
    pub swift_abi_references: Vec<(u64, u64, u64, u64, u64, u64)>,
    pub objc_runtime_symbols: Vec<(String, u64)>,
    pub scene_idle_ranges: Vec<(u64, u64)>,
    pub swift_abi_auth_sites: Vec<(u64, u64, u64)>,
    pub objc_cache_uuid: [u8; 16],
    pub objc_pointers: Vec<(u64, u64, u64, u64)>,
    pub embedded_dylibs: Vec<EmbeddedDylibData>,
    pub cache_overlays: Vec<CacheOverlayData>,
}

#[derive(Clone, Debug)]
pub struct CacheElfPiece {
    pub cache_offset: u64,
    pub size: u64,
    /// Darwin protection bits: 1=R, 2=W, 4=X
    pub protection: u64,
    pub path: std::path::PathBuf,
}

#[derive(Clone, Debug)]
pub struct CacheElfSummary {
    pub cache_start: u64,
    pub data_vaddr: u64,
    pub file_size: u64,
    pub program_headers: usize,
}

pub const IOS_BOOT_DESCRIPTOR_MAGIC: u64 = 0x0031_544f_4f42_4d48; // "HMBOOT1\0"
pub const IOS_BOOT_DESCRIPTOR_ABI_VERSION: u32 = 1;
pub const IOS_BOOT_DESCRIPTOR_SIZE: usize = 168;

#[derive(Clone, Debug)]
pub struct IosBootSegmentData {
    pub offset: u64,
    pub vm_size: u64,
    /// Darwin protection bits: 1=R, 2=W, 4=X
    pub protection: u64,
    /// Bridged segment bytes (padded to `vm_size`).
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct IosBootElfInput {
    pub dyld_span: u64,
    pub dyld_entry_offset: u64,
    pub dyld_witness_location: u64,
    pub dyld_witness_target: u64,
    pub dyld_original: Vec<u8>,
    pub dyld_segments: Vec<IosBootSegmentData>,
    pub objc_source: Vec<u8>,
    pub objc_text: Vec<u8>,
    pub objc_linkedit: Vec<u8>,
    pub objc_file_size: u64,
    pub objc_text_size: u64,
    pub objc_span: u64,
    pub objc_signature_offset: u64,
    pub objc_signature_size: u64,
    pub objc_code_end: u64,
    pub objc_pool_count: usize,
}

fn align_up(v: u64, align: u64) -> u64 {
    if align <= 1 {
        return v;
    }
    (v + align - 1) & !(align - 1)
}

fn darwin_prot_to_elf_flags(prot: u64) -> u32 {
    (if prot & 1 != 0 { PF_R } else { 0 })
        | (if prot & 2 != 0 { PF_W } else { 0 })
        | (if prot & 4 != 0 { PF_X } else { 0 })
}

fn sysv_hash(name: &[u8]) -> u32 {
    let mut h: u32 = 0;
    for &b in name {
        h = (h << 4).wrapping_add(b as u32);
        let g = h & 0xf000_0000;
        if g != 0 {
            h ^= g >> 24;
        }
        h &= !g;
    }
    h
}

fn gnu_hash(name: &[u8]) -> u32 {
    let mut h: u32 = 5381;
    for &b in name {
        h = h.wrapping_mul(33).wrapping_add(b as u32);
    }
    h
}

fn encode_adrp(rd: u32, pc: u64, target: u64) -> Result<u32> {
    let delta_pages = ((target & !0xfff) as i64 - (pc & !0xfff) as i64) >> 12;
    if !(-(1 << 20)..(1 << 20)).contains(&delta_pages) {
        return Err(format!("ADRP target out of range: pc={pc:#x} target={target:#x}"));
    }
    let imm = delta_pages as u32;
    let immlo = imm & 0x3;
    let immhi = (imm >> 2) & 0x7ffff;
    Ok(0x9000_0000 | (immlo << 29) | (immhi << 5) | (rd & 31))
}

fn encode_add_imm12(rd: u32, rn: u32, imm12: u64) -> Result<u32> {
    if imm12 >= 0x1000 {
        return Err(format!("ADD imm12 out of range: {imm12:#x}"));
    }
    Ok(0x9100_0000 | ((imm12 as u32) << 10) | ((rn & 31) << 5) | (rd & 31))
}

fn encode_ldr_u64_imm(rt: u32, rn: u32, byte_off: u64) -> Result<u32> {
    if !byte_off.is_multiple_of(8) || byte_off / 8 >= 0x1000 {
        return Err(format!("LDR u64 offset invalid: {byte_off:#x}"));
    }
    let scaled = (byte_off / 8) as u32;
    Ok(0xf940_0000 | (scaled << 10) | ((rn & 31) << 5) | (rt & 31))
}

fn encode_br(rn: u32) -> u32 {
    0xd61f_0000 | ((rn & 31) << 5)
}

fn encode_ret() -> u32 {
    0xd65f_03c0
}

struct StrTab {
    bytes: Vec<u8>,
}

impl StrTab {
    fn new() -> Self {
        Self { bytes: vec![0] }
    }

    fn add(&mut self, s: &str) -> u32 {
        let off = self.bytes.len() as u32;
        self.bytes.extend_from_slice(s.as_bytes());
        self.bytes.push(0);
        off
    }
}

struct DynSym {
    name: String,
    name_off: u32,
    info: u8,
    shndx: u16,
    value: u64,
    size: u64,
}

fn build_sysv_hash_table(syms: &[DynSym], nbucket: u32) -> Vec<u8> {
    let nchain = syms.len() as u32;
    let mut buckets = vec![0u32; nbucket as usize];
    let mut chains = vec![0u32; nchain as usize];
    for (idx, sym) in syms.iter().enumerate().skip(1) {
        let b = (sysv_hash(sym.name.as_bytes()) % nbucket) as usize;
        chains[idx] = buckets[b];
        buckets[b] = idx as u32;
    }
    let mut out = Vec::with_capacity((2 + nbucket as usize + nchain as usize) * 4);
    out.extend_from_slice(&nbucket.to_le_bytes());
    out.extend_from_slice(&nchain.to_le_bytes());
    for v in buckets {
        out.extend_from_slice(&v.to_le_bytes());
    }
    for v in chains {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

/// Builds a `.gnu.hash` section. `syms[symoffset..]` must already be sorted by
/// `gnu_hash(name) % nbuckets`.
fn build_gnu_hash_table(syms: &[DynSym], symoffset: u32, nbuckets: u32) -> Vec<u8> {
    let bloom_size: u32 = 1;
    let bloom_shift: u32 = 6;
    let mut bloom: u64 = 0;
    let mut buckets = vec![0u32; nbuckets as usize];
    let defined = &syms[symoffset as usize..];
    let mut chains = vec![0u32; defined.len()];

    for (rel_i, sym) in defined.iter().enumerate() {
        let h = gnu_hash(sym.name.as_bytes());
        bloom |= 1u64 << (h & 63);
        bloom |= 1u64 << ((h >> bloom_shift) & 63);
        let b = (h % nbuckets) as usize;
        if buckets[b] == 0 {
            buckets[b] = symoffset + rel_i as u32;
        }
        let next_same_bucket = defined
            .get(rel_i + 1)
            .is_some_and(|n| (gnu_hash(n.name.as_bytes()) % nbuckets) as usize == b);
        chains[rel_i] = if next_same_bucket { h & !1 } else { h | 1 };
    }

    let mut out = Vec::new();
    out.extend_from_slice(&nbuckets.to_le_bytes());
    out.extend_from_slice(&symoffset.to_le_bytes());
    out.extend_from_slice(&bloom_size.to_le_bytes());
    out.extend_from_slice(&bloom_shift.to_le_bytes());
    out.extend_from_slice(&bloom.to_le_bytes());
    for b in buckets {
        out.extend_from_slice(&b.to_le_bytes());
    }
    for c in chains {
        out.extend_from_slice(&c.to_le_bytes());
    }
    out
}

#[derive(Clone)]
struct Phdr {
    p_type: u32,
    p_flags: u32,
    p_offset: u64,
    p_vaddr: u64,
    p_paddr: u64,
    p_filesz: u64,
    p_memsz: u64,
    p_align: u64,
}

impl Phdr {
    fn write_to(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.p_type.to_le_bytes());
        out.extend_from_slice(&self.p_flags.to_le_bytes());
        out.extend_from_slice(&self.p_offset.to_le_bytes());
        out.extend_from_slice(&self.p_vaddr.to_le_bytes());
        out.extend_from_slice(&self.p_paddr.to_le_bytes());
        out.extend_from_slice(&self.p_filesz.to_le_bytes());
        out.extend_from_slice(&self.p_memsz.to_le_bytes());
        out.extend_from_slice(&self.p_align.to_le_bytes());
    }
}

struct Shdr {
    sh_name: u32,
    sh_type: u32,
    sh_flags: u64,
    sh_addr: u64,
    sh_offset: u64,
    sh_size: u64,
    sh_link: u32,
    sh_info: u32,
    sh_addralign: u64,
    sh_entsize: u64,
}

impl Shdr {
    fn write_to(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.sh_name.to_le_bytes());
        out.extend_from_slice(&self.sh_type.to_le_bytes());
        out.extend_from_slice(&self.sh_flags.to_le_bytes());
        out.extend_from_slice(&self.sh_addr.to_le_bytes());
        out.extend_from_slice(&self.sh_offset.to_le_bytes());
        out.extend_from_slice(&self.sh_size.to_le_bytes());
        out.extend_from_slice(&self.sh_link.to_le_bytes());
        out.extend_from_slice(&self.sh_info.to_le_bytes());
        out.extend_from_slice(&self.sh_addralign.to_le_bytes());
        out.extend_from_slice(&self.sh_entsize.to_le_bytes());
    }
}

fn write_ehdr(
    out: &mut Vec<u8>,
    phoff: u64,
    shoff: u64,
    phnum: u16,
    shnum: u16,
    shstrndx: u16,
) {
    let mut e_ident = [0u8; 16];
    e_ident[0..4].copy_from_slice(b"\x7fELF");
    e_ident[4] = 2; // ELFCLASS64
    e_ident[5] = 1; // ELFDATA2LSB
    e_ident[6] = 1; // EV_CURRENT
    out.extend_from_slice(&e_ident);
    out.extend_from_slice(&ET_DYN.to_le_bytes());
    out.extend_from_slice(&EM_AARCH64.to_le_bytes());
    out.extend_from_slice(&EV_CURRENT.to_le_bytes());
    out.extend_from_slice(&0u64.to_le_bytes()); // e_entry
    out.extend_from_slice(&phoff.to_le_bytes());
    out.extend_from_slice(&shoff.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // e_flags
    out.extend_from_slice(&64u16.to_le_bytes()); // e_ehsize
    out.extend_from_slice(&56u16.to_le_bytes()); // e_phentsize
    out.extend_from_slice(&phnum.to_le_bytes());
    out.extend_from_slice(&64u16.to_le_bytes()); // e_shentsize
    out.extend_from_slice(&shnum.to_le_bytes());
    out.extend_from_slice(&shstrndx.to_le_bytes());
}

fn write_sym(out: &mut Vec<u8>, sym: &DynSym) {
    out.extend_from_slice(&sym.name_off.to_le_bytes());
    out.push(sym.info);
    out.push(0); // STV_DEFAULT
    out.extend_from_slice(&sym.shndx.to_le_bytes());
    out.extend_from_slice(&sym.value.to_le_bytes());
    out.extend_from_slice(&sym.size.to_le_bytes());
}

fn write_rela(out: &mut Vec<u8>, r_offset: u64, sym_idx: u32, r_type: u32, r_addend: i64) {
    let r_info = ((sym_idx as u64) << 32) | (r_type as u64);
    out.extend_from_slice(&r_offset.to_le_bytes());
    out.extend_from_slice(&r_info.to_le_bytes());
    out.extend_from_slice(&r_addend.to_le_bytes());
}

fn write_dyn(out: &mut Vec<u8>, tag: u64, val: u64) {
    out.extend_from_slice(&tag.to_le_bytes());
    out.extend_from_slice(&val.to_le_bytes());
}

fn pad_to(out: &mut Vec<u8>, target_len: usize) {
    if out.len() < target_len {
        out.resize(target_len, 0);
    }
}

/// Build a complete AArch64 OHOS shared object (`libhm_target_<module>.so`) in
/// pure Rust, matching the `HmTargetDescriptor` C ABI in
/// `native/platform/target_descriptor.h` and `signed_guest_view.cpp`.
pub fn build_target_elf(soname: &str, input: &TargetElfInput) -> Result<Vec<u8>> {
    if input.segments.is_empty() {
        return Err("target ELF requires at least one Mach-O segment".into());
    }
    for s in &input.segments {
        if s.offset % PAGE_16K != 0 || s.vm_size == 0 || s.vm_size % PAGE_16K != 0 {
            return Err(format!(
                "target segment must be 16 KiB aligned: offset={:#x} size={:#x}",
                s.offset, s.vm_size
            ));
        }
        if s.protection & 6 == 6 {
            return Err("target ELF rejects writable executable segment".into());
        }
        if s.bytes.len() as u64 > s.vm_size {
            return Err("target segment bytes exceed vm_size".into());
        }
    }
    for d in &input.embedded_dylibs {
        if d.segments.is_empty() || d.span == 0 {
            return Err(format!(
                "embedded dylib '{}' requires non-empty segments and span",
                d.relative_path
            ));
        }
        let span_aligned = align_up(d.span, PAGE_16K);
        for s in &d.segments {
            if s.vm_size == 0 || s.vm_offset + s.vm_size > span_aligned {
                return Err(format!(
                    "embedded dylib '{}' segment out of span: vm_offset={:#x} vm_size={:#x} span={:#x}",
                    d.relative_path, s.vm_offset, s.vm_size, d.span
                ));
            }
            if s.protection & 6 == 6 {
                return Err(format!(
                    "embedded dylib '{}' rejects writable executable segment",
                    d.relative_path
                ));
            }
            if s.bytes.len() as u64 > s.vm_size {
                return Err(format!(
                    "embedded dylib '{}' segment bytes exceed vm_size",
                    d.relative_path
                ));
            }
        }
    }

    // Build .rodata payload (pure data arrays & C strings, zero pointers inside).
    let mut rodata = Vec::new();
    let mut push_ro = |align: usize, data: &[u8]| -> u64 {
        let off = align_up(rodata.len() as u64, align as u64) as usize;
        rodata.resize(off, 0);
        rodata.extend_from_slice(data);
        off as u64
    };

    // 1. HmTargetSegment[] { u64 offset, u64 size, u64 protection }
    let mut buf = Vec::new();
    for s in &input.segments {
        buf.extend_from_slice(&s.offset.to_le_bytes());
        buf.extend_from_slice(&s.vm_size.to_le_bytes());
        buf.extend_from_slice(&s.protection.to_le_bytes());
    }
    let off_segments = push_ro(8, &buf);

    // 2. HmTargetSwiftVwtAddressSite[] { u64 pc, u64 fileOffset, u32 metadataLoad, u32 operation }
    buf.clear();
    if input.swift_vwt_address_sites.is_empty() {
        buf.resize(24, 0);
    } else {
        for &(pc, file, load, op) in &input.swift_vwt_address_sites {
            buf.extend_from_slice(&pc.to_le_bytes());
            buf.extend_from_slice(&file.to_le_bytes());
            buf.extend_from_slice(&load.to_le_bytes());
            buf.extend_from_slice(&op.to_le_bytes());
        }
    }
    let off_vwt_sites = push_ro(8, &buf);

    // 3. HmTargetSwiftLocalType[] { u64 offset, u64 first, u64 second }
    buf.clear();
    if input.swift_local_types.is_empty() {
        buf.resize(24, 0);
    } else {
        for &(o, a, b) in &input.swift_local_types {
            buf.extend_from_slice(&o.to_le_bytes());
            buf.extend_from_slice(&a.to_le_bytes());
            buf.extend_from_slice(&b.to_le_bytes());
        }
    }
    let off_local_types = push_ro(8, &buf);

    // 4. HmTargetSwiftLocalConformance[] { u64 offset, u64 first, u64 second }
    buf.clear();
    if input.swift_local_conformances.is_empty() {
        buf.resize(24, 0);
    } else {
        for &(o, a, b) in &input.swift_local_conformances {
            buf.extend_from_slice(&o.to_le_bytes());
            buf.extend_from_slice(&a.to_le_bytes());
            buf.extend_from_slice(&b.to_le_bytes());
        }
    }
    let off_local_conf = push_ro(8, &buf);

    // 5. HmTargetSwiftValueWitnessLoad[] { u64 pc, u32 metadataLoad, u32 layoutLoad }
    buf.clear();
    if input.swift_value_witness_loads.is_empty() {
        buf.resize(16, 0);
    } else {
        for &(pc, ml, ll) in &input.swift_value_witness_loads {
            buf.extend_from_slice(&pc.to_le_bytes());
            buf.extend_from_slice(&ml.to_le_bytes());
            buf.extend_from_slice(&ll.to_le_bytes());
        }
    }
    let off_vwt_loads = push_ro(8, &buf);

    // 6. HmTargetSwiftOpaque[] { u64 offset, u64 header, u64 accessor }
    buf.clear();
    if input.swift_opaques.is_empty() {
        buf.resize(24, 0);
    } else {
        for &(o, h, a) in &input.swift_opaques {
            buf.extend_from_slice(&o.to_le_bytes());
            buf.extend_from_slice(&h.to_le_bytes());
            buf.extend_from_slice(&a.to_le_bytes());
        }
    }
    let off_opaques = push_ro(8, &buf);

    // 7. HmTargetSwiftWitness[] { u64 slot, u64 target, u64 caller }
    buf.clear();
    if input.swift_witnesses.is_empty() {
        buf.resize(24, 0);
    } else {
        for &(s, t, c) in &input.swift_witnesses {
            buf.extend_from_slice(&s.to_le_bytes());
            buf.extend_from_slice(&t.to_le_bytes());
            buf.extend_from_slice(&c.to_le_bytes());
        }
    }
    let off_witnesses = push_ro(8, &buf);

    // 8. HmTargetSwiftAbiReference[] { u64 slot, target, cacheTarget, first, second, diversity }
    buf.clear();
    if input.swift_abi_references.is_empty() {
        buf.resize(48, 0);
    } else {
        for &(s, t, ct, f, sc, d) in &input.swift_abi_references {
            buf.extend_from_slice(&s.to_le_bytes());
            buf.extend_from_slice(&t.to_le_bytes());
            buf.extend_from_slice(&ct.to_le_bytes());
            buf.extend_from_slice(&f.to_le_bytes());
            buf.extend_from_slice(&sc.to_le_bytes());
            buf.extend_from_slice(&d.to_le_bytes());
        }
    }
    let off_abi_refs = push_ro(8, &buf);

    // 9. Strings for HmTargetObjcRuntimeSymbol[].name
    let mut objc_name_ro_offsets = Vec::with_capacity(input.objc_runtime_symbols.len());
    for (name, _) in &input.objc_runtime_symbols {
        let mut s = name.as_bytes().to_vec();
        s.push(0);
        objc_name_ro_offsets.push(push_ro(1, &s));
    }

    // 10. HmTargetSceneIdleRange[] { u64 begin, u64 end }
    buf.clear();
    if input.scene_idle_ranges.is_empty() {
        buf.resize(16, 0);
    } else {
        for &(b, e) in &input.scene_idle_ranges {
            buf.extend_from_slice(&b.to_le_bytes());
            buf.extend_from_slice(&e.to_le_bytes());
        }
    }
    let off_idle_ranges = push_ro(8, &buf);

    // 11. HmTargetSwiftAbiAuthSite[] { u64 pc, u64 first, u64 second }
    buf.clear();
    if input.swift_abi_auth_sites.is_empty() {
        buf.resize(24, 0);
    } else {
        for &(pc, f, s) in &input.swift_abi_auth_sites {
            buf.extend_from_slice(&pc.to_le_bytes());
            buf.extend_from_slice(&f.to_le_bytes());
            buf.extend_from_slice(&s.to_le_bytes());
        }
    }
    let off_auth_sites = push_ro(8, &buf);

    // 12. objcCacheUuid[16]
    let off_cache_uuid = push_ro(1, &input.objc_cache_uuid);

    // 13. HmTargetObjcPointer[] { u64 slot, u64 target, u64 diversity, u64 cacheTarget }
    buf.clear();
    if input.objc_pointers.is_empty() {
        buf.resize(32, 0);
    } else {
        for &(s, t, d, ct) in &input.objc_pointers {
            buf.extend_from_slice(&s.to_le_bytes());
            buf.extend_from_slice(&t.to_le_bytes());
            buf.extend_from_slice(&d.to_le_bytes());
            buf.extend_from_slice(&ct.to_le_bytes());
        }
    }
    let off_objc_ptrs = push_ro(8, &buf);

    // 14. Embedded dylib relativePath C strings and HmEmbeddedDylibSegment[] arrays
    let mut embedded_path_ro_offsets = Vec::with_capacity(input.embedded_dylibs.len());
    let mut embedded_segs_ro_offsets = Vec::with_capacity(input.embedded_dylibs.len());
    for d in &input.embedded_dylibs {
        let mut path_bytes = d.relative_path.as_bytes().to_vec();
        path_bytes.push(0);
        embedded_path_ro_offsets.push(push_ro(1, &path_bytes));

        buf.clear();
        for s in &d.segments {
            buf.extend_from_slice(&s.vm_offset.to_le_bytes());
            buf.extend_from_slice(&s.vm_size.to_le_bytes());
            buf.extend_from_slice(&s.file_offset.to_le_bytes());
            buf.extend_from_slice(&s.file_size.to_le_bytes());
            buf.extend_from_slice(&s.protection.to_le_bytes());
            buf.extend_from_slice(&0u32.to_le_bytes()); // reserved
        }
        embedded_segs_ro_offsets.push(push_ro(8, &buf));
    }

    // Dynamic strings & symbols.
    // Section indices:
    // 0: NULL
    // 1: .note.ohos.ident
    // 2: .dynsym
    // 3: .gnu.hash
    // 4: .hash
    // 5: .dynstr
    // 6: .rela.dyn
    // 7: .rodata
    // 8: .text
    // 9: .data.rel.ro
    // 10: .dynamic
    // 11: .got
    // 12..12+N: .hm_target_i
    // 12+N: .shstrtab
    const SHIDX_RODATA: u16 = 7;
    const SHIDX_TEXT: u16 = 8;

    let overlay_table_size = if input.cache_overlays.is_empty() {
        0u64
    } else {
        16 + (input.cache_overlays.len() as u64) * 24
    };
    let off_overlays_in_rodata = if overlay_table_size > 0 {
        let placeholder = vec![0u8; overlay_table_size as usize];
        Some(push_ro(8, &placeholder))
    } else {
        None
    };

    let mut dynstr = StrTab::new();
    let str_needed = dynstr.add("libharmonios.so");
    let str_soname = dynstr.add(soname);
    let str_bind = dynstr.add("hm_runtime_bind_target_v1");

    let mut exported = vec![
        ("hm_target_descriptor_v1".to_string(), 12u64, STT_FUNC, SHIDX_TEXT),
        ("hm_target_register_v1".to_string(), 20u64, STT_FUNC, SHIDX_TEXT),
    ];
    if overlay_table_size > 0 {
        exported.push((
            "hm_target_cache_overlays_v1".to_string(),
            overlay_table_size,
            STT_OBJECT,
            SHIDX_RODATA,
        ));
    }
    let gnu_nbuckets = 2u32;
    exported.sort_by_key(|(name, _, _, _)| gnu_hash(name.as_bytes()) % gnu_nbuckets);

    let mut dynsyms = vec![
        DynSym {
            name: String::new(),
            name_off: 0,
            info: 0,
            shndx: SHN_UNDEF,
            value: 0,
            size: 0,
        },
        DynSym {
            name: "hm_runtime_bind_target_v1".into(),
            name_off: str_bind,
            info: (STB_GLOBAL << 4) | STT_FUNC,
            shndx: SHN_UNDEF,
            value: 0,
            size: 0,
        },
    ];
    let symoffset = dynsyms.len() as u32;
    for (name, size, stt, shndx) in &exported {
        let name_off = dynstr.add(name);
        dynsyms.push(DynSym {
            name: name.clone(),
            name_off,
            info: (STB_GLOBAL << 4) | *stt,
            shndx: *shndx,
            value: 0, // patched once section vaddr is known
            size: *size,
        });
    }

    let gnu_hash_bytes = build_gnu_hash_table(&dynsyms, symoffset, gnu_nbuckets);
    let sysv_hash_bytes = build_sysv_hash_table(&dynsyms, 3);

    // Count relocations:
    // - 15 R_AARCH64_RELATIVE inside HmTargetDescriptor
    // - input.objc_runtime_symbols.len() R_AARCH64_RELATIVE inside objc_runtime_symbols[]
    // - input.embedded_dylibs.len() * 3 R_AARCH64_RELATIVE inside embedded_dylibs[]
    // - 1 R_AARCH64_GLOB_DAT for .got[0] -> hm_runtime_bind_target_v1
    let relative_count = 15 + input.objc_runtime_symbols.len() + input.embedded_dylibs.len() * 3;
    let total_relas = relative_count + 1;
    let rela_size = (total_relas * 24) as u64;

    // Program headers count:
    // PHDR + LOAD(R) + LOAD(RX .text) + LOAD(RW relro/dyn/got) + N*LOAD(target segs)
    // + M*LOAD(embedded dylib segs) + optional LOAD(RX cache overlays)
    // + DYNAMIC + GNU_RELRO + GNU_STACK + NOTE
    let total_embedded_segs: usize = input.embedded_dylibs.iter().map(|d| d.segments.len()).sum();
    let overlay_phdr_count = usize::from(!input.cache_overlays.is_empty());
    let phnum = 8 + input.segments.len() + total_embedded_segs + overlay_phdr_count;
    let phdr_bytes = (phnum * 56) as u64;

    // Layout LOAD 0 (R): starts at vaddr=0, off=0
    let mut cur = 64 + phdr_bytes;
    cur = align_up(cur, 8);
    let off_note = cur;
    cur += OHOS_IDENT_NOTE.len() as u64;

    cur = align_up(cur, 8);
    let off_dynsym = cur;
    let size_dynsym = (dynsyms.len() * 24) as u64;
    cur += size_dynsym;

    cur = align_up(cur, 8);
    let off_gnu_hash = cur;
    cur += gnu_hash_bytes.len() as u64;

    cur = align_up(cur, 4);
    let off_sysv_hash = cur;
    cur += sysv_hash_bytes.len() as u64;

    let off_dynstr = cur;
    cur += dynstr.bytes.len() as u64;

    cur = align_up(cur, 8);
    let off_rela = cur;
    cur += rela_size;

    cur = align_up(cur, 8);
    let off_rodata = cur;
    cur += rodata.len() as u64;
    let load0_end = cur;

    // Layout LOAD 1 (RX .text): page-aligned (4 KiB)
    let off_text = align_up(load0_end, PAGE_4K);
    let vaddr_text = off_text;
    let size_text = 32u64; // 12 bytes (descriptor_v1) + 20 bytes (register_v1)

    // Assign symbol values in .text / .rodata
    let mut desc_fn_vaddr = 0u64;
    let mut reg_fn_vaddr = 0u64;
    for sym in &mut dynsyms[symoffset as usize..] {
        if sym.name == "hm_target_descriptor_v1" {
            sym.value = vaddr_text;
            desc_fn_vaddr = sym.value;
        } else if sym.name == "hm_target_register_v1" {
            sym.value = vaddr_text + 12;
            reg_fn_vaddr = sym.value;
        } else if sym.name == "hm_target_cache_overlays_v1" {
            if let Some(ov_ro_off) = off_overlays_in_rodata {
                sym.value = off_rodata + ov_ro_off;
            }
        }
    }

    // Layout LOAD 2 (RW: .data.rel.ro + .dynamic + .got): page-aligned (4 KiB)
    let off_rw = align_up(off_text + size_text, PAGE_4K);
    let vaddr_rw = off_rw;
    let vaddr_descriptor = vaddr_rw;
    let objc_syms_entries = input.objc_runtime_symbols.len().max(1);
    let off_objc_syms_in_rw = HM_TARGET_DESCRIPTOR_SIZE as u64; // 272 (8-byte aligned)
    let vaddr_objc_syms = vaddr_rw + off_objc_syms_in_rw;
    let embedded_dylibs_entries = input.embedded_dylibs.len().max(1);
    let off_embedded_dylibs_in_rw = off_objc_syms_in_rw + (objc_syms_entries * 16) as u64;
    let vaddr_embedded_dylibs = vaddr_rw + off_embedded_dylibs_in_rw;
    let size_relro = off_embedded_dylibs_in_rw + (embedded_dylibs_entries * 72) as u64;

    let off_dynamic = align_up(off_rw + size_relro, 8);
    let vaddr_dynamic = off_dynamic;
    let dyn_entries = 15u64; // 14 tags + DT_NULL
    let size_dynamic = dyn_entries * 16;

    let off_got = align_up(off_dynamic + size_dynamic, 8);
    let vaddr_got = off_got;
    let size_got = 8u64;
    let load2_end = off_got + size_got;

    // Layout LOAD 3..3+N: Mach-O target image segments starting at 16 KiB-aligned HM_TARGET_BASE
    let target_base_off = align_up(load2_end, PAGE_16K);
    let target_base_vaddr = target_base_off;

    // Verify segment contiguity/non-overlap and assign file offsets matching vaddrs
    let mut seg_file_offsets = Vec::with_capacity(input.segments.len());
    for s in &input.segments {
        let vaddr = target_base_vaddr + s.offset;
        let foff = target_base_off + s.offset;
        seg_file_offsets.push((foff, vaddr));
    }
    let mut cur_image_off = target_base_off + align_up(input.span, PAGE_16K);
    let mut dylib_base_vaddrs = Vec::with_capacity(input.embedded_dylibs.len());
    let mut dylib_seg_file_offsets: Vec<Vec<(u64, u64)>> =
        Vec::with_capacity(input.embedded_dylibs.len());
    for d in &input.embedded_dylibs {
        let dylib_base_off = align_up(cur_image_off, PAGE_16K);
        let dylib_base_vaddr = dylib_base_off;
        dylib_base_vaddrs.push(dylib_base_vaddr);
        let mut seg_offs = Vec::with_capacity(d.segments.len());
        for s in &d.segments {
            seg_offs.push((dylib_base_off + s.vm_offset, dylib_base_vaddr + s.vm_offset));
        }
        dylib_seg_file_offsets.push(seg_offs);
        cur_image_off = dylib_base_off + align_up(d.span, PAGE_16K);
    }
    let overlay_seg_info: Option<(u64, u64)> = if !input.cache_overlays.is_empty() {
        let ov_base_off = align_up(cur_image_off, PAGE_16K);
        let mut ov_cursor = ov_base_off;
        let ro_start = off_overlays_in_rodata.unwrap() as usize;
        rodata[ro_start..ro_start + 4].copy_from_slice(&0x484d_4f56u32.to_le_bytes()); // "HMOV"
        rodata[ro_start + 4..ro_start + 8].copy_from_slice(&1u32.to_le_bytes());
        rodata[ro_start + 8..ro_start + 16]
            .copy_from_slice(&(input.cache_overlays.len() as u64).to_le_bytes());
        for (idx, ov) in input.cache_overlays.iter().enumerate() {
            let entry_off = ro_start + 16 + idx * 24;
            let sz = align_up(ov.bytes.len() as u64, PAGE_16K);
            rodata[entry_off..entry_off + 8].copy_from_slice(&ov.cache_offset.to_le_bytes());
            rodata[entry_off + 8..entry_off + 16].copy_from_slice(&ov_cursor.to_le_bytes());
            rodata[entry_off + 16..entry_off + 24].copy_from_slice(&sz.to_le_bytes());
            ov_cursor += sz;
        }
        cur_image_off = ov_cursor;
        Some((ov_base_off, ov_cursor - ov_base_off))
    } else {
        None
    };
    let image_end_off = cur_image_off;

    // Encode .text AArch64 stubs
    let mut text_bytes = Vec::with_capacity(32);
    // hm_target_descriptor_v1 (at desc_fn_vaddr):
    //   adrp x0, vaddr_descriptor
    //   add  x0, x0, #(vaddr_descriptor & 0xfff)
    //   ret
    text_bytes.extend_from_slice(&encode_adrp(0, desc_fn_vaddr, vaddr_descriptor)?.to_le_bytes());
    text_bytes.extend_from_slice(&encode_add_imm12(0, 0, vaddr_descriptor & 0xfff)?.to_le_bytes());
    text_bytes.extend_from_slice(&encode_ret().to_le_bytes());

    // hm_target_register_v1 (at reg_fn_vaddr):
    //   adrp x0, vaddr_descriptor
    //   add  x0, x0, #(vaddr_descriptor & 0xfff)
    //   adrp x16, vaddr_got
    //   ldr  x16, [x16, #(vaddr_got & 0xfff)]
    //   br   x16
    text_bytes.extend_from_slice(&encode_adrp(0, reg_fn_vaddr, vaddr_descriptor)?.to_le_bytes());
    text_bytes.extend_from_slice(&encode_add_imm12(0, 0, vaddr_descriptor & 0xfff)?.to_le_bytes());
    text_bytes.extend_from_slice(&encode_adrp(16, reg_fn_vaddr + 8, vaddr_got)?.to_le_bytes());
    text_bytes.extend_from_slice(&encode_ldr_u64_imm(16, 16, vaddr_got & 0xfff)?.to_le_bytes());
    text_bytes.extend_from_slice(&encode_br(16).to_le_bytes());

    // Build .data.rel.ro (HmTargetDescriptor + HmTargetObjcRuntimeSymbol[]) and .rela.dyn
    let mut relro_bytes = Vec::with_capacity(size_relro as usize);
    let mut rela_bytes = Vec::with_capacity(rela_size as usize);

    let push_rel_ptr = |relro: &mut Vec<u8>, rela: &mut Vec<u8>, target_vaddr: u64| {
        let slot_vaddr = vaddr_rw + relro.len() as u64;
        relro.extend_from_slice(&target_vaddr.to_le_bytes());
        write_rela(rela, slot_vaddr, 0, R_AARCH64_RELATIVE, target_vaddr as i64);
    };

    // HmTargetDescriptor (exact 256-byte C struct layout)
    relro_bytes.extend_from_slice(&HM_TARGET_DESCRIPTOR_ABI_VERSION.to_le_bytes()); // 0
    relro_bytes.extend_from_slice(&HM_TARGET_DESCRIPTOR_SIZE.to_le_bytes()); // 4
    push_rel_ptr(&mut relro_bytes, &mut rela_bytes, target_base_vaddr); // 8: image
    relro_bytes.extend_from_slice(&input.span.to_le_bytes()); // 16: span
    relro_bytes.extend_from_slice(&input.entry_offset.to_le_bytes()); // 24: entryOffset
    relro_bytes.extend_from_slice(&input.entry_original_word.to_le_bytes()); // 32
    relro_bytes.extend_from_slice(&input.entry_replay_kind.to_le_bytes()); // 36
    relro_bytes.extend_from_slice(&input.entry_witness_installed.to_le_bytes()); // 40
    relro_bytes.extend_from_slice(&input.entry_witness_instruction.to_le_bytes()); // 44
    relro_bytes.extend_from_slice(&input.swift_vwt_address_brk.to_le_bytes()); // 48
    relro_bytes.extend_from_slice(&0u32.to_le_bytes()); // 52: alignment padding

    // 12 (ptr, count) pairs + objcCacheUuid + (objcPointers, objcPointerCount)
    let ro = |off: u64| off_rodata + off;
    push_rel_ptr(&mut relro_bytes, &mut rela_bytes, ro(off_segments));
    relro_bytes.extend_from_slice(&(input.segments.len() as u64).to_le_bytes());
    push_rel_ptr(&mut relro_bytes, &mut rela_bytes, ro(off_vwt_sites));
    relro_bytes.extend_from_slice(&(input.swift_vwt_address_sites.len() as u64).to_le_bytes());
    push_rel_ptr(&mut relro_bytes, &mut rela_bytes, ro(off_local_types));
    relro_bytes.extend_from_slice(&(input.swift_local_types.len() as u64).to_le_bytes());
    push_rel_ptr(&mut relro_bytes, &mut rela_bytes, ro(off_local_conf));
    relro_bytes.extend_from_slice(&(input.swift_local_conformances.len() as u64).to_le_bytes());
    push_rel_ptr(&mut relro_bytes, &mut rela_bytes, ro(off_vwt_loads));
    relro_bytes.extend_from_slice(&(input.swift_value_witness_loads.len() as u64).to_le_bytes());
    push_rel_ptr(&mut relro_bytes, &mut rela_bytes, ro(off_opaques));
    relro_bytes.extend_from_slice(&(input.swift_opaques.len() as u64).to_le_bytes());
    push_rel_ptr(&mut relro_bytes, &mut rela_bytes, ro(off_witnesses));
    relro_bytes.extend_from_slice(&(input.swift_witnesses.len() as u64).to_le_bytes());
    push_rel_ptr(&mut relro_bytes, &mut rela_bytes, ro(off_abi_refs));
    relro_bytes.extend_from_slice(&(input.swift_abi_references.len() as u64).to_le_bytes());
    push_rel_ptr(&mut relro_bytes, &mut rela_bytes, vaddr_objc_syms);
    relro_bytes.extend_from_slice(&(input.objc_runtime_symbols.len() as u64).to_le_bytes());
    push_rel_ptr(&mut relro_bytes, &mut rela_bytes, ro(off_idle_ranges));
    relro_bytes.extend_from_slice(&(input.scene_idle_ranges.len() as u64).to_le_bytes());
    push_rel_ptr(&mut relro_bytes, &mut rela_bytes, ro(off_auth_sites));
    relro_bytes.extend_from_slice(&(input.swift_abi_auth_sites.len() as u64).to_le_bytes());
    push_rel_ptr(&mut relro_bytes, &mut rela_bytes, ro(off_cache_uuid));
    push_rel_ptr(&mut relro_bytes, &mut rela_bytes, ro(off_objc_ptrs));
    relro_bytes.extend_from_slice(&(input.objc_pointers.len() as u64).to_le_bytes());
    push_rel_ptr(&mut relro_bytes, &mut rela_bytes, vaddr_embedded_dylibs);
    relro_bytes.extend_from_slice(&(input.embedded_dylibs.len() as u64).to_le_bytes());

    assert_eq!(relro_bytes.len(), HM_TARGET_DESCRIPTOR_SIZE as usize);

    // HmTargetObjcRuntimeSymbol[] { const char *name; uint64_t offset; }
    if input.objc_runtime_symbols.is_empty() {
        relro_bytes.resize(relro_bytes.len() + 16, 0);
    } else {
        for (i, (_, offset)) in input.objc_runtime_symbols.iter().enumerate() {
            push_rel_ptr(&mut relro_bytes, &mut rela_bytes, ro(objc_name_ro_offsets[i]));
            relro_bytes.extend_from_slice(&offset.to_le_bytes());
        }
    }

    // HmEmbeddedDylibDescriptor[] (72 bytes each)
    if input.embedded_dylibs.is_empty() {
        relro_bytes.resize(relro_bytes.len() + 72, 0);
    } else {
        for (k, d) in input.embedded_dylibs.iter().enumerate() {
            push_rel_ptr(
                &mut relro_bytes,
                &mut rela_bytes,
                ro(embedded_path_ro_offsets[k]),
            );
            push_rel_ptr(&mut relro_bytes, &mut rela_bytes, dylib_base_vaddrs[k]);
            relro_bytes.extend_from_slice(&d.span.to_le_bytes());
            relro_bytes.extend_from_slice(&d.file_size.to_le_bytes());
            relro_bytes.extend_from_slice(&d.slice_offset.to_le_bytes());
            relro_bytes.extend_from_slice(&d.signature_offset.to_le_bytes());
            relro_bytes.extend_from_slice(&d.signature_size.to_le_bytes());
            relro_bytes.extend_from_slice(&d.code_end.to_le_bytes());
            push_rel_ptr(
                &mut relro_bytes,
                &mut rela_bytes,
                ro(embedded_segs_ro_offsets[k]),
            );
            relro_bytes.extend_from_slice(&(d.segments.len() as u64).to_le_bytes());
        }
    }

    // Final non-relative relocation: .got[0] -> hm_runtime_bind_target_v1 (sym index 1)
    write_rela(&mut rela_bytes, vaddr_got, 1, R_AARCH64_GLOB_DAT, 0);
    assert_eq!(rela_bytes.len() as u64, rela_size);

    // Build .dynamic
    let mut dynamic_bytes = Vec::with_capacity(size_dynamic as usize);
    write_dyn(&mut dynamic_bytes, DT_NEEDED, str_needed as u64);
    write_dyn(&mut dynamic_bytes, DT_SONAME, str_soname as u64);
    write_dyn(&mut dynamic_bytes, DT_FLAGS, DF_BIND_NOW);
    write_dyn(&mut dynamic_bytes, DT_FLAGS_1, DF_1_NOW);
    write_dyn(&mut dynamic_bytes, DT_HASH, off_sysv_hash);
    write_dyn(&mut dynamic_bytes, DT_GNU_HASH, off_gnu_hash);
    write_dyn(&mut dynamic_bytes, DT_STRTAB, off_dynstr);
    write_dyn(&mut dynamic_bytes, DT_SYMTAB, off_dynsym);
    write_dyn(&mut dynamic_bytes, DT_STRSZ, dynstr.bytes.len() as u64);
    write_dyn(&mut dynamic_bytes, DT_SYMENT, 24);
    write_dyn(&mut dynamic_bytes, DT_RELA, off_rela);
    write_dyn(&mut dynamic_bytes, DT_RELASZ, rela_size);
    write_dyn(&mut dynamic_bytes, DT_RELAENT, 24);
    write_dyn(&mut dynamic_bytes, DT_RELACOUNT, relative_count as u64);
    write_dyn(&mut dynamic_bytes, DT_NULL, 0);

    // Build Program Headers
    let mut phdrs = Vec::with_capacity(phnum);
    phdrs.push(Phdr {
        p_type: PT_PHDR,
        p_flags: PF_R,
        p_offset: 64,
        p_vaddr: 64,
        p_paddr: 64,
        p_filesz: phdr_bytes,
        p_memsz: phdr_bytes,
        p_align: 8,
    });
    phdrs.push(Phdr {
        p_type: PT_LOAD,
        p_flags: PF_R,
        p_offset: 0,
        p_vaddr: 0,
        p_paddr: 0,
        p_filesz: load0_end,
        p_memsz: load0_end,
        p_align: PAGE_4K,
    });
    phdrs.push(Phdr {
        p_type: PT_LOAD,
        p_flags: PF_R | PF_X,
        p_offset: off_text,
        p_vaddr: vaddr_text,
        p_paddr: vaddr_text,
        p_filesz: size_text,
        p_memsz: size_text,
        p_align: PAGE_4K,
    });
    phdrs.push(Phdr {
        p_type: PT_LOAD,
        p_flags: PF_R | PF_W,
        p_offset: off_rw,
        p_vaddr: vaddr_rw,
        p_paddr: vaddr_rw,
        p_filesz: load2_end - off_rw,
        p_memsz: load2_end - off_rw,
        p_align: PAGE_4K,
    });
    for (i, s) in input.segments.iter().enumerate() {
        let (foff, vaddr) = seg_file_offsets[i];
        phdrs.push(Phdr {
            p_type: PT_LOAD,
            p_flags: darwin_prot_to_elf_flags(s.protection),
            p_offset: foff,
            p_vaddr: vaddr,
            p_paddr: vaddr,
            p_filesz: s.vm_size,
            p_memsz: s.vm_size,
            p_align: PAGE_16K,
        });
    }
    for (k, d) in input.embedded_dylibs.iter().enumerate() {
        for (i, s) in d.segments.iter().enumerate() {
            let (foff, vaddr) = dylib_seg_file_offsets[k][i];
            let seg_align = if vaddr % PAGE_16K == 0 {
                PAGE_16K
            } else {
                PAGE_4K
            };
            phdrs.push(Phdr {
                p_type: PT_LOAD,
                p_flags: darwin_prot_to_elf_flags(s.protection as u64),
                p_offset: foff,
                p_vaddr: vaddr,
                p_paddr: vaddr,
                p_filesz: s.vm_size,
                p_memsz: s.vm_size,
                p_align: seg_align,
            });
        }
    }
    if let Some((ov_off, ov_size)) = overlay_seg_info {
        phdrs.push(Phdr {
            p_type: PT_LOAD,
            p_flags: PF_R | PF_X,
            p_offset: ov_off,
            p_vaddr: ov_off,
            p_paddr: ov_off,
            p_filesz: ov_size,
            p_memsz: ov_size,
            p_align: PAGE_16K,
        });
    }
    phdrs.push(Phdr {
        p_type: PT_DYNAMIC,
        p_flags: PF_R | PF_W,
        p_offset: off_dynamic,
        p_vaddr: vaddr_dynamic,
        p_paddr: vaddr_dynamic,
        p_filesz: size_dynamic,
        p_memsz: size_dynamic,
        p_align: 8,
    });
    phdrs.push(Phdr {
        p_type: PT_GNU_RELRO,
        p_flags: PF_R,
        p_offset: off_rw,
        p_vaddr: vaddr_rw,
        p_paddr: vaddr_rw,
        p_filesz: load2_end - off_rw,
        p_memsz: align_up(load2_end - off_rw, PAGE_4K),
        p_align: 1,
    });
    phdrs.push(Phdr {
        p_type: PT_GNU_STACK,
        p_flags: PF_R | PF_W,
        p_offset: 0,
        p_vaddr: 0,
        p_paddr: 0,
        p_filesz: 0,
        p_memsz: 0,
        p_align: 16,
    });
    phdrs.push(Phdr {
        p_type: PT_NOTE,
        p_flags: PF_R,
        p_offset: off_note,
        p_vaddr: off_note,
        p_paddr: off_note,
        p_filesz: OHOS_IDENT_NOTE.len() as u64,
        p_memsz: OHOS_IDENT_NOTE.len() as u64,
        p_align: 8,
    });
    assert_eq!(phdrs.len(), phnum);

    // Build Section Headers + .shstrtab
    let mut shstrtab = StrTab::new();
    let mut shdrs = Vec::new();
    shdrs.push(Shdr {
        sh_name: 0,
        sh_type: SHT_NULL,
        sh_flags: 0,
        sh_addr: 0,
        sh_offset: 0,
        sh_size: 0,
        sh_link: 0,
        sh_info: 0,
        sh_addralign: 0,
        sh_entsize: 0,
    });
    let n_note = shstrtab.add(".note.ohos.ident");
    shdrs.push(Shdr {
        sh_name: n_note,
        sh_type: SHT_NOTE,
        sh_flags: SHF_ALLOC,
        sh_addr: off_note,
        sh_offset: off_note,
        sh_size: OHOS_IDENT_NOTE.len() as u64,
        sh_link: 0,
        sh_info: 0,
        sh_addralign: 8,
        sh_entsize: 0,
    });
    let n_dynsym = shstrtab.add(".dynsym");
    shdrs.push(Shdr {
        sh_name: n_dynsym,
        sh_type: SHT_DYNSYM,
        sh_flags: SHF_ALLOC,
        sh_addr: off_dynsym,
        sh_offset: off_dynsym,
        sh_size: size_dynsym,
        sh_link: 5, // .dynstr
        sh_info: 1, // first global
        sh_addralign: 8,
        sh_entsize: 24,
    });
    let n_gnu_hash = shstrtab.add(".gnu.hash");
    shdrs.push(Shdr {
        sh_name: n_gnu_hash,
        sh_type: SHT_GNU_HASH,
        sh_flags: SHF_ALLOC,
        sh_addr: off_gnu_hash,
        sh_offset: off_gnu_hash,
        sh_size: gnu_hash_bytes.len() as u64,
        sh_link: 2, // .dynsym
        sh_info: 0,
        sh_addralign: 8,
        sh_entsize: 0,
    });
    let n_hash = shstrtab.add(".hash");
    shdrs.push(Shdr {
        sh_name: n_hash,
        sh_type: SHT_HASH,
        sh_flags: SHF_ALLOC,
        sh_addr: off_sysv_hash,
        sh_offset: off_sysv_hash,
        sh_size: sysv_hash_bytes.len() as u64,
        sh_link: 2,
        sh_info: 0,
        sh_addralign: 4,
        sh_entsize: 4,
    });
    let n_dynstr = shstrtab.add(".dynstr");
    shdrs.push(Shdr {
        sh_name: n_dynstr,
        sh_type: SHT_STRTAB,
        sh_flags: SHF_ALLOC,
        sh_addr: off_dynstr,
        sh_offset: off_dynstr,
        sh_size: dynstr.bytes.len() as u64,
        sh_link: 0,
        sh_info: 0,
        sh_addralign: 1,
        sh_entsize: 0,
    });
    let n_rela = shstrtab.add(".rela.dyn");
    shdrs.push(Shdr {
        sh_name: n_rela,
        sh_type: SHT_RELA,
        sh_flags: SHF_ALLOC,
        sh_addr: off_rela,
        sh_offset: off_rela,
        sh_size: rela_size,
        sh_link: 2,
        sh_info: 0,
        sh_addralign: 8,
        sh_entsize: 24,
    });
    let n_rodata = shstrtab.add(".rodata");
    shdrs.push(Shdr {
        sh_name: n_rodata,
        sh_type: SHT_PROGBITS,
        sh_flags: SHF_ALLOC,
        sh_addr: off_rodata,
        sh_offset: off_rodata,
        sh_size: rodata.len() as u64,
        sh_link: 0,
        sh_info: 0,
        sh_addralign: 8,
        sh_entsize: 0,
    });
    let n_text = shstrtab.add(".text");
    shdrs.push(Shdr {
        sh_name: n_text,
        sh_type: SHT_PROGBITS,
        sh_flags: SHF_ALLOC | SHF_EXECINSTR,
        sh_addr: vaddr_text,
        sh_offset: off_text,
        sh_size: size_text,
        sh_link: 0,
        sh_info: 0,
        sh_addralign: 4,
        sh_entsize: 0,
    });
    let n_relro = shstrtab.add(".data.rel.ro");
    shdrs.push(Shdr {
        sh_name: n_relro,
        sh_type: SHT_PROGBITS,
        sh_flags: SHF_ALLOC | SHF_WRITE,
        sh_addr: vaddr_rw,
        sh_offset: off_rw,
        sh_size: size_relro,
        sh_link: 0,
        sh_info: 0,
        sh_addralign: 8,
        sh_entsize: 0,
    });
    let n_dynamic = shstrtab.add(".dynamic");
    shdrs.push(Shdr {
        sh_name: n_dynamic,
        sh_type: SHT_DYNAMIC,
        sh_flags: SHF_ALLOC | SHF_WRITE,
        sh_addr: vaddr_dynamic,
        sh_offset: off_dynamic,
        sh_size: size_dynamic,
        sh_link: 5,
        sh_info: 0,
        sh_addralign: 8,
        sh_entsize: 16,
    });
    let n_got = shstrtab.add(".got");
    shdrs.push(Shdr {
        sh_name: n_got,
        sh_type: SHT_PROGBITS,
        sh_flags: SHF_ALLOC | SHF_WRITE,
        sh_addr: vaddr_got,
        sh_offset: off_got,
        sh_size: size_got,
        sh_link: 0,
        sh_info: 0,
        sh_addralign: 8,
        sh_entsize: 0,
    });
    for (i, s) in input.segments.iter().enumerate() {
        let name = shstrtab.add(&format!(".hm_target_{i}"));
        let (foff, vaddr) = seg_file_offsets[i];
        let mut flags = SHF_ALLOC;
        if s.protection & 2 != 0 {
            flags |= SHF_WRITE;
        }
        if s.protection & 4 != 0 {
            flags |= SHF_EXECINSTR;
        }
        shdrs.push(Shdr {
            sh_name: name,
            sh_type: SHT_PROGBITS,
            sh_flags: flags,
            sh_addr: vaddr,
            sh_offset: foff,
            sh_size: s.vm_size,
            sh_link: 0,
            sh_info: 0,
            sh_addralign: PAGE_16K,
            sh_entsize: 0,
        });
    }
    for (k, d) in input.embedded_dylibs.iter().enumerate() {
        for (i, s) in d.segments.iter().enumerate() {
            let name = shstrtab.add(&format!(".hm_dylib_{k}_{i}"));
            let (foff, vaddr) = dylib_seg_file_offsets[k][i];
            let mut flags = SHF_ALLOC;
            if s.protection & 2 != 0 {
                flags |= SHF_WRITE;
            }
            if s.protection & 4 != 0 {
                flags |= SHF_EXECINSTR;
            }
            shdrs.push(Shdr {
                sh_name: name,
                sh_type: SHT_PROGBITS,
                sh_flags: flags,
                sh_addr: vaddr,
                sh_offset: foff,
                sh_size: s.vm_size,
                sh_link: 0,
                sh_info: 0,
                sh_addralign: if vaddr % PAGE_16K == 0 {
                    PAGE_16K
                } else {
                    PAGE_4K
                },
                sh_entsize: 0,
            });
        }
    }
    if let Some((ov_off, ov_size)) = overlay_seg_info {
        let name = shstrtab.add(".hm_cache_overlays");
        shdrs.push(Shdr {
            sh_name: name,
            sh_type: SHT_PROGBITS,
            sh_flags: SHF_ALLOC | SHF_EXECINSTR,
            sh_addr: ov_off,
            sh_offset: ov_off,
            sh_size: ov_size,
            sh_link: 0,
            sh_info: 0,
            sh_addralign: PAGE_16K,
            sh_entsize: 0,
        });
    }
    let off_shstrtab = image_end_off;
    let n_shstrtab = shstrtab.add(".shstrtab");
    let shstrndx = shdrs.len() as u16;
    shdrs.push(Shdr {
        sh_name: n_shstrtab,
        sh_type: SHT_STRTAB,
        sh_flags: 0,
        sh_addr: 0,
        sh_offset: off_shstrtab,
        sh_size: shstrtab.bytes.len() as u64,
        sh_link: 0,
        sh_info: 0,
        sh_addralign: 1,
        sh_entsize: 0,
    });
    let off_shdrs = align_up(off_shstrtab + shstrtab.bytes.len() as u64, 8);

    // Emit final ELF image
    let total_size = (off_shdrs + (shdrs.len() * 64) as u64) as usize;
    let mut elf = Vec::with_capacity(total_size);
    write_ehdr(&mut elf, 64, off_shdrs, phdrs.len() as u16, shdrs.len() as u16, shstrndx);
    for p in &phdrs {
        p.write_to(&mut elf);
    }
    pad_to(&mut elf, off_note as usize);
    elf.extend_from_slice(&OHOS_IDENT_NOTE);
    pad_to(&mut elf, off_dynsym as usize);
    for sym in &dynsyms {
        write_sym(&mut elf, sym);
    }
    pad_to(&mut elf, off_gnu_hash as usize);
    elf.extend_from_slice(&gnu_hash_bytes);
    pad_to(&mut elf, off_sysv_hash as usize);
    elf.extend_from_slice(&sysv_hash_bytes);
    pad_to(&mut elf, off_dynstr as usize);
    elf.extend_from_slice(&dynstr.bytes);
    pad_to(&mut elf, off_rela as usize);
    elf.extend_from_slice(&rela_bytes);
    pad_to(&mut elf, off_rodata as usize);
    elf.extend_from_slice(&rodata);
    pad_to(&mut elf, off_text as usize);
    elf.extend_from_slice(&text_bytes);
    pad_to(&mut elf, off_rw as usize);
    elf.extend_from_slice(&relro_bytes);
    pad_to(&mut elf, off_dynamic as usize);
    elf.extend_from_slice(&dynamic_bytes);
    pad_to(&mut elf, off_got as usize);
    elf.extend_from_slice(&0u64.to_le_bytes());

    for (i, s) in input.segments.iter().enumerate() {
        let (foff, _) = seg_file_offsets[i];
        pad_to(&mut elf, foff as usize);
        elf.extend_from_slice(&s.bytes);
        pad_to(&mut elf, (foff + s.vm_size) as usize);
    }
    for (k, d) in input.embedded_dylibs.iter().enumerate() {
        for (i, s) in d.segments.iter().enumerate() {
            let (foff, _) = dylib_seg_file_offsets[k][i];
            pad_to(&mut elf, foff as usize);
            elf.extend_from_slice(&s.bytes);
            pad_to(&mut elf, (foff + s.vm_size) as usize);
        }
    }
    if let Some((ov_off, _)) = overlay_seg_info {
        let mut cursor = ov_off;
        for ov in &input.cache_overlays {
            pad_to(&mut elf, cursor as usize);
            elf.extend_from_slice(&ov.bytes);
            let sz = align_up(ov.bytes.len() as u64, PAGE_16K);
            cursor += sz;
            pad_to(&mut elf, cursor as usize);
        }
    }
    pad_to(&mut elf, off_shstrtab as usize);
    elf.extend_from_slice(&shstrtab.bytes);
    pad_to(&mut elf, off_shdrs as usize);
    for sh in &shdrs {
        sh.write_to(&mut elf);
    }
    Ok(elf)
}

pub const HM_CACHE_EXT_MAGIC_V1: u64 = 0x0031_5458_4543_4d48; // "HMCEXT1\0"
pub const HM_CACHE_EXT_VERSION_V1: u32 = 1;

/// Streams a complete AArch64 OHOS `libhm_ioscache.so` directly to `output_path`
/// without invoking `clang`, `ld.lld`, or creating multi-GB intermediate `.o` files.
pub fn write_cache_elf(
    output_path: &Path,
    soname: &str,
    descriptor: &[u8],
    data_blob: &[u8],
    region_size: u64,
    pac_mode: u64,
    part_count: u64,
    pieces: &[CacheElfPiece],
) -> Result<CacheElfSummary> {
    if pieces.is_empty() || pieces[0].cache_offset != 0 {
        return Err("cache ELF requires first piece at cache offset 0".into());
    }
    for p in pieces {
        if p.cache_offset % PAGE_16K != 0 || p.size == 0 || p.size % PAGE_16K != 0 {
            return Err(format!(
                "cache piece must be 16 KiB aligned: offset={:#x} size={:#x}",
                p.cache_offset, p.size
            ));
        }
        if p.protection & 6 == 6 {
            return Err("cache ELF rejects writable executable range".into());
        }
    }

    let tail = align_up(region_size, PAGE_16K) - PAGE_16K;
    let max_end = pieces
        .iter()
        .map(|p| p.cache_offset + p.size)
        .max()
        .unwrap_or(0);
    let need_reserve = max_end <= tail;

    // Coalesce strictly contiguous, same-permission cache pieces into single PT_LOAD
    // segments (preserving exact 16 KiB alignment, VA layout, and XPM W^X invariants).
    struct MergedPieceLoad {
        flags: u32,
        cache_offset: u64,
        size: u64,
        first_piece_idx: usize,
    }
    let mut merged_loads: Vec<MergedPieceLoad> = Vec::with_capacity(pieces.len());
    for (i, p) in pieces.iter().enumerate() {
        let flags = darwin_prot_to_elf_flags(p.protection);
        if let Some(last) = merged_loads.last_mut() {
            if last.flags == flags && last.cache_offset + last.size == p.cache_offset {
                last.size += p.size;
                continue;
            }
        }
        merged_loads.push(MergedPieceLoad {
            flags,
            cache_offset: p.cache_offset,
            size: p.size,
            first_piece_idx: i,
        });
    }

    // Program headers:
    // PHDR + LOAD(R header/descriptor/data) + LOAD(RW .dynamic) + M*LOAD(merged pieces)
    // + optional LOAD(reserve NOBITS) + DYNAMIC + GNU_STACK + NOTE
    let phnum = 6 + merged_loads.len() + usize::from(need_reserve);
    let phdr_bytes = (phnum * 56) as u64;

    // Exported symbols (all defined in R/piece sections, zero undefined symbols)
    // Section indices:
    // 0: NULL
    // 1: .note.ohos.ident
    // 2: .dynsym
    // 3: .gnu.hash
    // 4: .hash
    // 5: .dynstr
    // 6: .rodata.hm_cache_descriptor
    // 7: .rodata.hm_cache_data
    // 8: .dynamic
    // 9..9+N: .hm_cache_i
    // (+ optional .hm_cache_reserve)
    // last: .shstrtab
    const SHIDX_DESC: u16 = 6;
    const SHIDX_DATA: u16 = 7;
    const SHIDX_BASE: u16 = 9;

    let mut dynstr = StrTab::new();
    let str_soname = dynstr.add(soname);

    let gnu_nbuckets = 4u32;
    let mut exported = vec![
        ("hm_ios_cache_descriptor", SHIDX_DESC, descriptor.len() as u64),
        ("hm_ios_cache_descriptor_end", SHIDX_DESC, 0u64),
        ("hm_ios_cache_pac_mode", SHIDX_DESC, 8u64),
        ("hm_ios_cache_part_count", SHIDX_DESC, 8u64),
        ("hm_ios_cache_data", SHIDX_DATA, data_blob.len() as u64),
        ("hm_ios_cache_data_end", SHIDX_DATA, 0u64),
        ("hm_ios_cache_base", SHIDX_BASE, 0u64),
    ];
    exported.sort_by_key(|(name, _, _)| gnu_hash(name.as_bytes()) % gnu_nbuckets);

    let mut dynsyms = vec![DynSym {
        name: String::new(),
        name_off: 0,
        info: 0,
        shndx: SHN_UNDEF,
        value: 0,
        size: 0,
    }];
    let symoffset = 1u32;
    for &(name, shndx, size) in &exported {
        let name_off = dynstr.add(name);
        dynsyms.push(DynSym {
            name: name.into(),
            name_off,
            info: (STB_GLOBAL << 4) | STT_OBJECT,
            shndx,
            value: 0,
            size,
        });
    }

    let gnu_hash_bytes = build_gnu_hash_table(&dynsyms, symoffset, gnu_nbuckets);
    let sysv_hash_bytes = build_sysv_hash_table(&dynsyms, 5);

    // Layout LOAD 0 (R)
    let mut cur = align_up(64 + phdr_bytes, 8);
    let off_note = cur;
    cur += OHOS_IDENT_NOTE.len() as u64;
    cur = align_up(cur, 8);
    let off_dynsym = cur;
    let size_dynsym = (dynsyms.len() * 24) as u64;
    cur += size_dynsym;
    cur = align_up(cur, 8);
    let off_gnu_hash = cur;
    cur += gnu_hash_bytes.len() as u64;
    cur = align_up(cur, 4);
    let off_sysv_hash = cur;
    cur += sysv_hash_bytes.len() as u64;
    let off_dynstr = cur;
    cur += dynstr.bytes.len() as u64;
    cur = align_up(cur, 8);
    let off_desc = cur;
    cur += descriptor.len() as u64;
    let off_desc_end = cur;
    cur = align_up(cur, 8);
    let off_pac_mode = cur;
    cur += 8;
    let off_part_count = cur;
    cur += 8;
    cur = align_up(cur, PAGE_16K);
    let off_data = cur;
    cur += data_blob.len() as u64;
    let off_data_end = cur;
    let load0_end = cur;

    // Layout LOAD 1 (RW .dynamic) — aligned to 16 KiB so LOAD 0 (p_align=16K) never overlaps
    let off_dynamic = align_up(load0_end, PAGE_16K);
    let vaddr_dynamic = off_dynamic;
    let dyn_entries = 9u64;
    let size_dynamic = dyn_entries * 16;

    // Cache virtual base starts after .dynamic, 16 KiB aligned
    let cache_start = align_up(off_dynamic + size_dynamic, PAGE_16K);

    // Assign compact file offsets for each piece, maintaining (p_vaddr % 16K == p_offset % 16K == 0)
    let mut file_cursor = cache_start;
    let mut piece_foffs = Vec::with_capacity(pieces.len());
    for p in pieces {
        let foff = align_up(file_cursor, PAGE_16K);
        piece_foffs.push(foff);
        file_cursor = foff + p.size;
    }

    // Patch symbol values
    for sym in &mut dynsyms[1..] {
        sym.value = match sym.name.as_str() {
            "hm_ios_cache_descriptor" => off_desc,
            "hm_ios_cache_descriptor_end" => off_desc_end,
            "hm_ios_cache_pac_mode" => off_pac_mode,
            "hm_ios_cache_part_count" => off_part_count,
            "hm_ios_cache_data" => off_data,
            "hm_ios_cache_data_end" => off_data_end,
            "hm_ios_cache_base" => cache_start,
            _ => 0,
        };
    }

    // Build .dynamic
    let mut dynamic_bytes = Vec::with_capacity(size_dynamic as usize);
    write_dyn(&mut dynamic_bytes, DT_SONAME, str_soname as u64);
    write_dyn(&mut dynamic_bytes, DT_HASH, off_sysv_hash);
    write_dyn(&mut dynamic_bytes, DT_GNU_HASH, off_gnu_hash);
    write_dyn(&mut dynamic_bytes, DT_STRTAB, off_dynstr);
    write_dyn(&mut dynamic_bytes, DT_SYMTAB, off_dynsym);
    write_dyn(&mut dynamic_bytes, DT_STRSZ, dynstr.bytes.len() as u64);
    write_dyn(&mut dynamic_bytes, DT_SYMENT, 24);
    write_dyn(&mut dynamic_bytes, DT_FLAGS, DF_BIND_NOW);
    write_dyn(&mut dynamic_bytes, DT_NULL, 0);

    // Build Program Headers
    let mut phdrs = Vec::with_capacity(phnum);
    phdrs.push(Phdr {
        p_type: PT_PHDR,
        p_flags: PF_R,
        p_offset: 64,
        p_vaddr: 64,
        p_paddr: 64,
        p_filesz: phdr_bytes,
        p_memsz: phdr_bytes,
        p_align: 8,
    });
    phdrs.push(Phdr {
        p_type: PT_LOAD,
        p_flags: PF_R,
        p_offset: 0,
        p_vaddr: 0,
        p_paddr: 0,
        p_filesz: load0_end,
        p_memsz: load0_end,
        p_align: PAGE_16K,
    });
    phdrs.push(Phdr {
        p_type: PT_LOAD,
        p_flags: PF_R | PF_W,
        p_offset: off_dynamic,
        p_vaddr: vaddr_dynamic,
        p_paddr: vaddr_dynamic,
        p_filesz: size_dynamic,
        p_memsz: size_dynamic,
        p_align: PAGE_4K,
    });
    for m in &merged_loads {
        let vaddr = cache_start + m.cache_offset;
        phdrs.push(Phdr {
            p_type: PT_LOAD,
            p_flags: m.flags,
            p_offset: piece_foffs[m.first_piece_idx],
            p_vaddr: vaddr,
            p_paddr: vaddr,
            p_filesz: m.size,
            p_memsz: m.size,
            p_align: PAGE_16K,
        });
    }
    if need_reserve {
        let vaddr = cache_start + tail;
        phdrs.push(Phdr {
            p_type: PT_LOAD,
            p_flags: PF_R,
            p_offset: file_cursor,
            p_vaddr: vaddr,
            p_paddr: vaddr,
            p_filesz: 0,
            p_memsz: PAGE_16K,
            p_align: PAGE_16K,
        });
    }
    phdrs.push(Phdr {
        p_type: PT_DYNAMIC,
        p_flags: PF_R | PF_W,
        p_offset: off_dynamic,
        p_vaddr: vaddr_dynamic,
        p_paddr: vaddr_dynamic,
        p_filesz: size_dynamic,
        p_memsz: size_dynamic,
        p_align: 8,
    });
    phdrs.push(Phdr {
        p_type: PT_GNU_STACK,
        p_flags: PF_R | PF_W,
        p_offset: 0,
        p_vaddr: 0,
        p_paddr: 0,
        p_filesz: 0,
        p_memsz: 0,
        p_align: 16,
    });
    phdrs.push(Phdr {
        p_type: PT_NOTE,
        p_flags: PF_R,
        p_offset: off_note,
        p_vaddr: off_note,
        p_paddr: off_note,
        p_filesz: OHOS_IDENT_NOTE.len() as u64,
        p_memsz: OHOS_IDENT_NOTE.len() as u64,
        p_align: 8,
    });
    assert_eq!(phdrs.len(), phnum);

    // Build Section Headers
    let mut shstrtab = StrTab::new();
    let mut shdrs = Vec::new();
    shdrs.push(Shdr {
        sh_name: 0,
        sh_type: SHT_NULL,
        sh_flags: 0,
        sh_addr: 0,
        sh_offset: 0,
        sh_size: 0,
        sh_link: 0,
        sh_info: 0,
        sh_addralign: 0,
        sh_entsize: 0,
    });
    let n_note = shstrtab.add(".note.ohos.ident");
    shdrs.push(Shdr {
        sh_name: n_note,
        sh_type: SHT_NOTE,
        sh_flags: SHF_ALLOC,
        sh_addr: off_note,
        sh_offset: off_note,
        sh_size: OHOS_IDENT_NOTE.len() as u64,
        sh_link: 0,
        sh_info: 0,
        sh_addralign: 8,
        sh_entsize: 0,
    });
    let n_dynsym = shstrtab.add(".dynsym");
    shdrs.push(Shdr {
        sh_name: n_dynsym,
        sh_type: SHT_DYNSYM,
        sh_flags: SHF_ALLOC,
        sh_addr: off_dynsym,
        sh_offset: off_dynsym,
        sh_size: size_dynsym,
        sh_link: 5,
        sh_info: 1,
        sh_addralign: 8,
        sh_entsize: 24,
    });
    let n_gnu = shstrtab.add(".gnu.hash");
    shdrs.push(Shdr {
        sh_name: n_gnu,
        sh_type: SHT_GNU_HASH,
        sh_flags: SHF_ALLOC,
        sh_addr: off_gnu_hash,
        sh_offset: off_gnu_hash,
        sh_size: gnu_hash_bytes.len() as u64,
        sh_link: 2,
        sh_info: 0,
        sh_addralign: 8,
        sh_entsize: 0,
    });
    let n_hash = shstrtab.add(".hash");
    shdrs.push(Shdr {
        sh_name: n_hash,
        sh_type: SHT_HASH,
        sh_flags: SHF_ALLOC,
        sh_addr: off_sysv_hash,
        sh_offset: off_sysv_hash,
        sh_size: sysv_hash_bytes.len() as u64,
        sh_link: 2,
        sh_info: 0,
        sh_addralign: 4,
        sh_entsize: 4,
    });
    let n_dynstr = shstrtab.add(".dynstr");
    shdrs.push(Shdr {
        sh_name: n_dynstr,
        sh_type: SHT_STRTAB,
        sh_flags: SHF_ALLOC,
        sh_addr: off_dynstr,
        sh_offset: off_dynstr,
        sh_size: dynstr.bytes.len() as u64,
        sh_link: 0,
        sh_info: 0,
        sh_addralign: 1,
        sh_entsize: 0,
    });
    let n_desc = shstrtab.add(".rodata.hm_cache_descriptor");
    shdrs.push(Shdr {
        sh_name: n_desc,
        sh_type: SHT_PROGBITS,
        sh_flags: SHF_ALLOC,
        sh_addr: off_desc,
        sh_offset: off_desc,
        sh_size: descriptor.len() as u64,
        sh_link: 0,
        sh_info: 0,
        sh_addralign: 8,
        sh_entsize: 0,
    });
    let n_data = shstrtab.add(".rodata.hm_cache_data");
    shdrs.push(Shdr {
        sh_name: n_data,
        sh_type: SHT_PROGBITS,
        sh_flags: SHF_ALLOC,
        sh_addr: off_data,
        sh_offset: off_data,
        sh_size: data_blob.len() as u64,
        sh_link: 0,
        sh_info: 0,
        sh_addralign: PAGE_16K,
        sh_entsize: 0,
    });
    let n_dyn = shstrtab.add(".dynamic");
    shdrs.push(Shdr {
        sh_name: n_dyn,
        sh_type: SHT_DYNAMIC,
        sh_flags: SHF_ALLOC | SHF_WRITE,
        sh_addr: vaddr_dynamic,
        sh_offset: off_dynamic,
        sh_size: size_dynamic,
        sh_link: 5,
        sh_info: 0,
        sh_addralign: 8,
        sh_entsize: 16,
    });
    for (i, p) in pieces.iter().enumerate() {
        let name = shstrtab.add(&format!(".hm_cache_{i}"));
        let mut flags = SHF_ALLOC;
        if p.protection & 2 != 0 {
            flags |= SHF_WRITE;
        }
        if p.protection & 4 != 0 {
            flags |= SHF_EXECINSTR;
        }
        shdrs.push(Shdr {
            sh_name: name,
            sh_type: SHT_PROGBITS,
            sh_flags: flags,
            sh_addr: cache_start + p.cache_offset,
            sh_offset: piece_foffs[i],
            sh_size: p.size,
            sh_link: 0,
            sh_info: 0,
            sh_addralign: PAGE_16K,
            sh_entsize: 0,
        });
    }
    if need_reserve {
        let name = shstrtab.add(".hm_cache_reserve");
        shdrs.push(Shdr {
            sh_name: name,
            sh_type: SHT_NOBITS,
            sh_flags: SHF_ALLOC,
            sh_addr: cache_start + tail,
            sh_offset: file_cursor,
            sh_size: PAGE_16K,
            sh_link: 0,
            sh_info: 0,
            sh_addralign: PAGE_16K,
            sh_entsize: 0,
        });
    }
    let off_shstrtab = file_cursor;
    let n_shstrtab = shstrtab.add(".shstrtab");
    let shstrndx = shdrs.len() as u16;
    shdrs.push(Shdr {
        sh_name: n_shstrtab,
        sh_type: SHT_STRTAB,
        sh_flags: 0,
        sh_addr: 0,
        sh_offset: off_shstrtab,
        sh_size: shstrtab.bytes.len() as u64,
        sh_link: 0,
        sh_info: 0,
        sh_addralign: 1,
        sh_entsize: 0,
    });
    let off_shdrs = align_up(off_shstrtab + shstrtab.bytes.len() as u64, 8);
    let final_size = off_shdrs + (shdrs.len() * 64) as u64;

    if let Some(parent) = output_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let file = File::create(output_path)
        .map_err(|e| format!("create {}: {e}", output_path.display()))?;
    let mut w = BufWriter::with_capacity(4 * 1024 * 1024, file);
    let mut written = 0u64;

    let write_zeros = |w: &mut BufWriter<File>, written: &mut u64, target: u64| -> Result<()> {
        if target < *written {
            return Err("internal ELF stream cursor moved backwards".into());
        }
        let mut rem = target - *written;
        let zeros = [0u8; 65536];
        while rem > 0 {
            let chunk = (rem as usize).min(zeros.len());
            w.write_all(&zeros[..chunk]).map_err(|e| e.to_string())?;
            rem -= chunk as u64;
            *written += chunk as u64;
        }
        Ok(())
    };
    let write_slice = |w: &mut BufWriter<File>, written: &mut u64, bytes: &[u8]| -> Result<()> {
        w.write_all(bytes).map_err(|e| e.to_string())?;
        *written += bytes.len() as u64;
        Ok(())
    };

    // Assemble metadata prefix in memory (small)
    let mut prefix = Vec::with_capacity(off_desc as usize);
    write_ehdr(&mut prefix, 64, off_shdrs, phdrs.len() as u16, shdrs.len() as u16, shstrndx);
    for p in &phdrs {
        p.write_to(&mut prefix);
    }
    pad_to(&mut prefix, off_note as usize);
    prefix.extend_from_slice(&OHOS_IDENT_NOTE);
    pad_to(&mut prefix, off_dynsym as usize);
    for sym in &dynsyms {
        write_sym(&mut prefix, sym);
    }
    pad_to(&mut prefix, off_gnu_hash as usize);
    prefix.extend_from_slice(&gnu_hash_bytes);
    pad_to(&mut prefix, off_sysv_hash as usize);
    prefix.extend_from_slice(&sysv_hash_bytes);
    pad_to(&mut prefix, off_dynstr as usize);
    prefix.extend_from_slice(&dynstr.bytes);
    pad_to(&mut prefix, off_desc as usize);

    write_slice(&mut w, &mut written, &prefix)?;
    write_slice(&mut w, &mut written, descriptor)?;
    write_zeros(&mut w, &mut written, off_pac_mode)?;
    write_slice(&mut w, &mut written, &pac_mode.to_le_bytes())?;
    write_zeros(&mut w, &mut written, off_part_count)?;
    write_slice(&mut w, &mut written, &part_count.max(1).to_le_bytes())?;
    write_zeros(&mut w, &mut written, off_data)?;
    write_slice(&mut w, &mut written, data_blob)?;
    write_zeros(&mut w, &mut written, off_dynamic)?;
    write_slice(&mut w, &mut written, &dynamic_bytes)?;

    // Stream piece files directly into output
    let mut io_buf = vec![0u8; 2 * 1024 * 1024];
    for (i, p) in pieces.iter().enumerate() {
        write_zeros(&mut w, &mut written, piece_foffs[i])?;
        let mut src = File::open(&p.path)
            .map_err(|e| format!("open cache piece {}: {e}", p.path.display()))?;
        let mut copied = 0u64;
        loop {
            let n = src.read(&mut io_buf).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            write_slice(&mut w, &mut written, &io_buf[..n])?;
            copied += n as u64;
        }
        if copied != p.size {
            return Err(format!(
                "cache piece {} size mismatch: expected {}, got {}",
                p.path.display(),
                p.size,
                copied
            ));
        }
    }

    write_zeros(&mut w, &mut written, off_shstrtab)?;
    write_slice(&mut w, &mut written, &shstrtab.bytes)?;
    write_zeros(&mut w, &mut written, off_shdrs)?;
    let mut sh_bytes = Vec::with_capacity(shdrs.len() * 64);
    for sh in &shdrs {
        sh.write_to(&mut sh_bytes);
    }
    write_slice(&mut w, &mut written, &sh_bytes)?;
    w.flush().map_err(|e| e.to_string())?;
    assert_eq!(written, final_size);

    Ok(CacheElfSummary {
        cache_start,
        data_vaddr: off_data,
        file_size: final_size,
        program_headers: phdrs.len(),
    })
}

/// Streams an overflow AArch64 OHOS shared cache part (`libhm_ioscache_p2.so`, ...)
/// packing all overflow `CacheElfPiece`s contiguously into a single `PF_R | PF_X`
/// `PT_LOAD` segment at low 16 KiB-aligned `p_vaddr` (`p_offset == p_vaddr`) and
/// exporting `.rodata` symbol `hm_ios_cache_ext_v1` (`HmCacheExtHeaderV1`).
pub fn write_cache_ext_elf(
    output_path: &Path,
    soname: &str,
    part_index: u32,
    primary_uuid: [u8; 16],
    pieces: &[CacheElfPiece],
) -> Result<()> {
    if part_index < 2 {
        return Err(format!("cache ext ELF requires part_index >= 2, got {part_index}"));
    }
    if pieces.is_empty() {
        return Err("cache ext ELF requires at least one piece".into());
    }
    let mut total_payload_size = 0u64;
    for p in pieces {
        if p.cache_offset % PAGE_16K != 0 || p.size == 0 || p.size % PAGE_16K != 0 {
            return Err(format!(
                "cache ext piece must be 16 KiB aligned: offset={:#x} size={:#x}",
                p.cache_offset, p.size
            ));
        }
        if p.protection & 6 == 6 {
            return Err("cache ext ELF rejects writable executable range".into());
        }
        total_payload_size = total_payload_size
            .checked_add(p.size)
            .ok_or("cache ext payload size overflow")?;
    }

    // Program headers:
    // PHDR + LOAD(R header/ext table) + LOAD(RW .dynamic) + LOAD(RX contiguous pieces)
    // + DYNAMIC + GNU_STACK + NOTE
    let phnum = 7usize;
    let phdr_bytes = (phnum * 56) as u64;

    // Section indices:
    // 0: NULL
    // 1: .note.ohos.ident
    // 2: .dynsym
    // 3: .gnu.hash
    // 4: .hash
    // 5: .dynstr
    // 6: .rodata.hm_cache_ext
    // 7: .dynamic
    // 8: .hm_cache_ext_payload
    // 9: .shstrtab
    const SHIDX_EXT: u16 = 6;
    let ext_table_size = 40u64 + (pieces.len() as u64) * 24;

    let mut dynstr = StrTab::new();
    let str_soname = dynstr.add(soname);
    let str_ext = dynstr.add("hm_ios_cache_ext_v1");

    let mut dynsyms = vec![
        DynSym {
            name: String::new(),
            name_off: 0,
            info: 0,
            shndx: SHN_UNDEF,
            value: 0,
            size: 0,
        },
        DynSym {
            name: "hm_ios_cache_ext_v1".into(),
            name_off: str_ext,
            info: (STB_GLOBAL << 4) | STT_OBJECT,
            shndx: SHIDX_EXT,
            value: 0,
            size: ext_table_size,
        },
    ];
    let gnu_hash_bytes = build_gnu_hash_table(&dynsyms, 1, 1);
    let sysv_hash_bytes = build_sysv_hash_table(&dynsyms, 1);

    // Layout LOAD 0 (R)
    let mut cur = align_up(64 + phdr_bytes, 8);
    let off_note = cur;
    cur += OHOS_IDENT_NOTE.len() as u64;
    cur = align_up(cur, 8);
    let off_dynsym = cur;
    let size_dynsym = (dynsyms.len() * 24) as u64;
    cur += size_dynsym;
    cur = align_up(cur, 8);
    let off_gnu_hash = cur;
    cur += gnu_hash_bytes.len() as u64;
    cur = align_up(cur, 4);
    let off_sysv_hash = cur;
    cur += sysv_hash_bytes.len() as u64;
    let off_dynstr = cur;
    cur += dynstr.bytes.len() as u64;
    cur = align_up(cur, 8);
    let off_ext = cur;
    cur += ext_table_size;
    let load0_end = cur;

    // Layout LOAD 1 (RW .dynamic) — aligned to 16 KiB so LOAD 0 (p_align=16K) never overlaps
    let off_dynamic = align_up(load0_end, PAGE_16K);
    let vaddr_dynamic = off_dynamic;
    let dyn_entries = 9u64;
    let size_dynamic = dyn_entries * 16;

    // Layout LOAD 2 (RX contiguous payload) — 16 KiB aligned right after .dynamic
    let payload_start = align_up(off_dynamic + size_dynamic, PAGE_16K);

    // Patch exported symbol value
    dynsyms[1].value = off_ext;

    // Build HmCacheExtHeaderV1 + HmCacheExtEntryV1[count]
    let mut ext_table = Vec::with_capacity(ext_table_size as usize);
    ext_table.extend_from_slice(&HM_CACHE_EXT_MAGIC_V1.to_le_bytes());
    ext_table.extend_from_slice(&HM_CACHE_EXT_VERSION_V1.to_le_bytes());
    ext_table.extend_from_slice(&part_index.to_le_bytes());
    ext_table.extend_from_slice(&primary_uuid);
    ext_table.extend_from_slice(&(pieces.len() as u64).to_le_bytes());
    let mut piece_file_cursor = payload_start;
    for p in pieces {
        ext_table.extend_from_slice(&p.cache_offset.to_le_bytes());
        ext_table.extend_from_slice(&piece_file_cursor.to_le_bytes());
        ext_table.extend_from_slice(&p.size.to_le_bytes());
        piece_file_cursor += p.size;
    }
    assert_eq!(ext_table.len() as u64, ext_table_size);
    assert_eq!(piece_file_cursor, payload_start + total_payload_size);

    // Build .dynamic
    let mut dynamic_bytes = Vec::with_capacity(size_dynamic as usize);
    write_dyn(&mut dynamic_bytes, DT_SONAME, str_soname as u64);
    write_dyn(&mut dynamic_bytes, DT_HASH, off_sysv_hash);
    write_dyn(&mut dynamic_bytes, DT_GNU_HASH, off_gnu_hash);
    write_dyn(&mut dynamic_bytes, DT_STRTAB, off_dynstr);
    write_dyn(&mut dynamic_bytes, DT_SYMTAB, off_dynsym);
    write_dyn(&mut dynamic_bytes, DT_STRSZ, dynstr.bytes.len() as u64);
    write_dyn(&mut dynamic_bytes, DT_SYMENT, 24);
    write_dyn(&mut dynamic_bytes, DT_FLAGS, DF_BIND_NOW);
    write_dyn(&mut dynamic_bytes, DT_NULL, 0);

    // Build Program Headers
    let mut phdrs = Vec::with_capacity(phnum);
    phdrs.push(Phdr {
        p_type: PT_PHDR,
        p_flags: PF_R,
        p_offset: 64,
        p_vaddr: 64,
        p_paddr: 64,
        p_filesz: phdr_bytes,
        p_memsz: phdr_bytes,
        p_align: 8,
    });
    phdrs.push(Phdr {
        p_type: PT_LOAD,
        p_flags: PF_R,
        p_offset: 0,
        p_vaddr: 0,
        p_paddr: 0,
        p_filesz: load0_end,
        p_memsz: load0_end,
        p_align: PAGE_16K,
    });
    phdrs.push(Phdr {
        p_type: PT_LOAD,
        p_flags: PF_R | PF_W,
        p_offset: off_dynamic,
        p_vaddr: vaddr_dynamic,
        p_paddr: vaddr_dynamic,
        p_filesz: size_dynamic,
        p_memsz: size_dynamic,
        p_align: PAGE_4K,
    });
    phdrs.push(Phdr {
        p_type: PT_LOAD,
        p_flags: PF_R | PF_X,
        p_offset: payload_start,
        p_vaddr: payload_start,
        p_paddr: payload_start,
        p_filesz: total_payload_size,
        p_memsz: total_payload_size,
        p_align: PAGE_16K,
    });
    phdrs.push(Phdr {
        p_type: PT_DYNAMIC,
        p_flags: PF_R | PF_W,
        p_offset: off_dynamic,
        p_vaddr: vaddr_dynamic,
        p_paddr: vaddr_dynamic,
        p_filesz: size_dynamic,
        p_memsz: size_dynamic,
        p_align: 8,
    });
    phdrs.push(Phdr {
        p_type: PT_GNU_STACK,
        p_flags: PF_R | PF_W,
        p_offset: 0,
        p_vaddr: 0,
        p_paddr: 0,
        p_filesz: 0,
        p_memsz: 0,
        p_align: 16,
    });
    phdrs.push(Phdr {
        p_type: PT_NOTE,
        p_flags: PF_R,
        p_offset: off_note,
        p_vaddr: off_note,
        p_paddr: off_note,
        p_filesz: OHOS_IDENT_NOTE.len() as u64,
        p_memsz: OHOS_IDENT_NOTE.len() as u64,
        p_align: 8,
    });
    assert_eq!(phdrs.len(), phnum);

    // Build Section Headers
    let mut shstrtab = StrTab::new();
    let mut shdrs = Vec::new();
    shdrs.push(Shdr {
        sh_name: 0,
        sh_type: SHT_NULL,
        sh_flags: 0,
        sh_addr: 0,
        sh_offset: 0,
        sh_size: 0,
        sh_link: 0,
        sh_info: 0,
        sh_addralign: 0,
        sh_entsize: 0,
    });
    let n_note = shstrtab.add(".note.ohos.ident");
    shdrs.push(Shdr {
        sh_name: n_note,
        sh_type: SHT_NOTE,
        sh_flags: SHF_ALLOC,
        sh_addr: off_note,
        sh_offset: off_note,
        sh_size: OHOS_IDENT_NOTE.len() as u64,
        sh_link: 0,
        sh_info: 0,
        sh_addralign: 8,
        sh_entsize: 0,
    });
    let n_dynsym = shstrtab.add(".dynsym");
    shdrs.push(Shdr {
        sh_name: n_dynsym,
        sh_type: SHT_DYNSYM,
        sh_flags: SHF_ALLOC,
        sh_addr: off_dynsym,
        sh_offset: off_dynsym,
        sh_size: size_dynsym,
        sh_link: 5,
        sh_info: 1,
        sh_addralign: 8,
        sh_entsize: 24,
    });
    let n_gnu = shstrtab.add(".gnu.hash");
    shdrs.push(Shdr {
        sh_name: n_gnu,
        sh_type: SHT_GNU_HASH,
        sh_flags: SHF_ALLOC,
        sh_addr: off_gnu_hash,
        sh_offset: off_gnu_hash,
        sh_size: gnu_hash_bytes.len() as u64,
        sh_link: 2,
        sh_info: 0,
        sh_addralign: 8,
        sh_entsize: 0,
    });
    let n_hash = shstrtab.add(".hash");
    shdrs.push(Shdr {
        sh_name: n_hash,
        sh_type: SHT_HASH,
        sh_flags: SHF_ALLOC,
        sh_addr: off_sysv_hash,
        sh_offset: off_sysv_hash,
        sh_size: sysv_hash_bytes.len() as u64,
        sh_link: 2,
        sh_info: 0,
        sh_addralign: 4,
        sh_entsize: 4,
    });
    let n_dynstr = shstrtab.add(".dynstr");
    shdrs.push(Shdr {
        sh_name: n_dynstr,
        sh_type: SHT_STRTAB,
        sh_flags: SHF_ALLOC,
        sh_addr: off_dynstr,
        sh_offset: off_dynstr,
        sh_size: dynstr.bytes.len() as u64,
        sh_link: 0,
        sh_info: 0,
        sh_addralign: 1,
        sh_entsize: 0,
    });
    let n_ext = shstrtab.add(".rodata.hm_cache_ext");
    shdrs.push(Shdr {
        sh_name: n_ext,
        sh_type: SHT_PROGBITS,
        sh_flags: SHF_ALLOC,
        sh_addr: off_ext,
        sh_offset: off_ext,
        sh_size: ext_table_size,
        sh_link: 0,
        sh_info: 0,
        sh_addralign: 8,
        sh_entsize: 0,
    });
    let n_dyn = shstrtab.add(".dynamic");
    shdrs.push(Shdr {
        sh_name: n_dyn,
        sh_type: SHT_DYNAMIC,
        sh_flags: SHF_ALLOC | SHF_WRITE,
        sh_addr: vaddr_dynamic,
        sh_offset: off_dynamic,
        sh_size: size_dynamic,
        sh_link: 5,
        sh_info: 0,
        sh_addralign: 8,
        sh_entsize: 16,
    });
    let n_payload = shstrtab.add(".hm_cache_ext_payload");
    shdrs.push(Shdr {
        sh_name: n_payload,
        sh_type: SHT_PROGBITS,
        sh_flags: SHF_ALLOC | SHF_EXECINSTR,
        sh_addr: payload_start,
        sh_offset: payload_start,
        sh_size: total_payload_size,
        sh_link: 0,
        sh_info: 0,
        sh_addralign: PAGE_16K,
        sh_entsize: 0,
    });
    let off_shstrtab = payload_start + total_payload_size;
    let n_shstrtab = shstrtab.add(".shstrtab");
    let shstrndx = shdrs.len() as u16;
    shdrs.push(Shdr {
        sh_name: n_shstrtab,
        sh_type: SHT_STRTAB,
        sh_flags: 0,
        sh_addr: 0,
        sh_offset: off_shstrtab,
        sh_size: shstrtab.bytes.len() as u64,
        sh_link: 0,
        sh_info: 0,
        sh_addralign: 1,
        sh_entsize: 0,
    });
    let off_shdrs = align_up(off_shstrtab + shstrtab.bytes.len() as u64, 8);
    let final_size = off_shdrs + (shdrs.len() * 64) as u64;

    if let Some(parent) = output_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let file = File::create(output_path)
        .map_err(|e| format!("create {}: {e}", output_path.display()))?;
    let mut w = BufWriter::with_capacity(4 * 1024 * 1024, file);
    let mut written = 0u64;

    let write_zeros = |w: &mut BufWriter<File>, written: &mut u64, target: u64| -> Result<()> {
        if target < *written {
            return Err("internal ELF stream cursor moved backwards".into());
        }
        let mut rem = target - *written;
        let zeros = [0u8; 65536];
        while rem > 0 {
            let chunk = (rem as usize).min(zeros.len());
            w.write_all(&zeros[..chunk]).map_err(|e| e.to_string())?;
            rem -= chunk as u64;
            *written += chunk as u64;
        }
        Ok(())
    };
    let write_slice = |w: &mut BufWriter<File>, written: &mut u64, bytes: &[u8]| -> Result<()> {
        w.write_all(bytes).map_err(|e| e.to_string())?;
        *written += bytes.len() as u64;
        Ok(())
    };

    let mut prefix = Vec::with_capacity(off_ext as usize);
    write_ehdr(&mut prefix, 64, off_shdrs, phdrs.len() as u16, shdrs.len() as u16, shstrndx);
    for p in &phdrs {
        p.write_to(&mut prefix);
    }
    pad_to(&mut prefix, off_note as usize);
    prefix.extend_from_slice(&OHOS_IDENT_NOTE);
    pad_to(&mut prefix, off_dynsym as usize);
    for sym in &dynsyms {
        write_sym(&mut prefix, sym);
    }
    pad_to(&mut prefix, off_gnu_hash as usize);
    prefix.extend_from_slice(&gnu_hash_bytes);
    pad_to(&mut prefix, off_sysv_hash as usize);
    prefix.extend_from_slice(&sysv_hash_bytes);
    pad_to(&mut prefix, off_dynstr as usize);
    prefix.extend_from_slice(&dynstr.bytes);
    pad_to(&mut prefix, off_ext as usize);

    write_slice(&mut w, &mut written, &prefix)?;
    write_slice(&mut w, &mut written, &ext_table)?;
    write_zeros(&mut w, &mut written, off_dynamic)?;
    write_slice(&mut w, &mut written, &dynamic_bytes)?;
    write_zeros(&mut w, &mut written, payload_start)?;

    let mut io_buf = vec![0u8; 2 * 1024 * 1024];
    for p in pieces {
        let mut src = File::open(&p.path)
            .map_err(|e| format!("open cache ext piece {}: {e}", p.path.display()))?;
        let mut copied = 0u64;
        loop {
            let n = src.read(&mut io_buf).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            write_slice(&mut w, &mut written, &io_buf[..n])?;
            copied += n as u64;
        }
        if copied != p.size {
            return Err(format!(
                "cache ext piece {} size mismatch: expected {}, got {}",
                p.path.display(),
                p.size,
                copied
            ));
        }
    }

    write_zeros(&mut w, &mut written, off_shstrtab)?;
    write_slice(&mut w, &mut written, &shstrtab.bytes)?;
    write_zeros(&mut w, &mut written, off_shdrs)?;
    let mut sh_bytes = Vec::with_capacity(shdrs.len() * 64);
    for sh in &shdrs {
        sh.write_to(&mut sh_bytes);
    }
    write_slice(&mut w, &mut written, &sh_bytes)?;
    w.flush().map_err(|e| e.to_string())?;
    assert_eq!(written, final_size);
    Ok(())
}

/// Emits a standalone zero-relocation HarmonyOS AArch64 ELF64 (`libhm_iosboot.so`)
/// containing the bridged `/usr/lib/dyld` image and `/usr/lib/libobjc-trampolines.dylib`
/// (+ pool pages), plus `HmIosBootDescriptorV1`.
pub fn build_iosboot_elf(soname: &str, input: &IosBootElfInput) -> Result<Vec<u8>> {
    if input.dyld_segments.is_empty()
        || input.dyld_span == 0
        || !input.dyld_span.is_multiple_of(PAGE_16K)
    {
        return Err("invalid dyld segments or span for libhm_iosboot.so".into());
    }
    if input.objc_pool_count == 0 || input.objc_pool_count > 64 {
        return Err("invalid objc pool count for libhm_iosboot.so".into());
    }
    if input.objc_text_size == 0
        || !input.objc_text_size.is_multiple_of(PAGE_16K)
        || input.objc_text.len() as u64 != input.objc_text_size
    {
        return Err("invalid objc text size for libhm_iosboot.so".into());
    }
    let linkedit_size = input
        .objc_span
        .checked_sub(input.objc_text_size)
        .ok_or("objc span smaller than text size")?;
    if linkedit_size == 0
        || linkedit_size % PAGE_16K != 0
        || input.objc_linkedit.len() as u64 != linkedit_size
    {
        return Err("invalid objc linkedit size for libhm_iosboot.so".into());
    }
    for s in &input.dyld_segments {
        if s.offset % PAGE_16K != 0 || s.vm_size == 0 || s.vm_size % PAGE_16K != 0 {
            return Err(format!(
                "dyld segment must be 16 KiB aligned: off={:#x} size={:#x}",
                s.offset, s.vm_size
            ));
        }
        if s.protection & 6 == 6 {
            return Err("iosboot ELF rejects writable executable dyld segment".into());
        }
        if s.bytes.len() as u64 != s.vm_size {
            return Err("dyld segment bytes length must equal vm_size".into());
        }
    }

    // Program headers:
    // PHDR + LOAD(R metadata/source) + LOAD(RW .dynamic) + dyld segments
    // + objcText(RX) + objcLinkedit(R) + pools*(RW data + RX text)
    // + DYNAMIC + GNU_STACK + NOTE
    let dyld_load_count = input.dyld_segments.len();
    let pool_load_count = input.objc_pool_count * 2;
    let phnum = 6 + dyld_load_count + 2 + pool_load_count;
    let phdr_bytes = (phnum * 56) as u64;

    const SHIDX_RODATA: u16 = 6;

    let mut dynstr = StrTab::new();
    let str_soname = dynstr.add(soname);

    let gnu_nbuckets = 4u32;
    let mut exported = vec![
        ("hm_ios_boot_base", SHIDX_RODATA, 0u64),
        (
            "hm_ios_boot_descriptor_v1",
            SHIDX_RODATA,
            IOS_BOOT_DESCRIPTOR_SIZE as u64,
        ),
    ];
    exported.sort_by_key(|(name, _, _)| gnu_hash(name.as_bytes()) % gnu_nbuckets);

    let mut dynsyms = vec![DynSym {
        name: String::new(),
        name_off: 0,
        info: 0,
        shndx: SHN_UNDEF,
        value: 0,
        size: 0,
    }];
    let symoffset = 1u32;
    for &(name, shndx, size) in &exported {
        let name_off = dynstr.add(name);
        dynsyms.push(DynSym {
            name: name.into(),
            name_off,
            info: (STB_GLOBAL << 4) | STT_OBJECT,
            shndx,
            value: 0,
            size,
        });
    }
    let gnu_hash_bytes = build_gnu_hash_table(&dynsyms, symoffset, gnu_nbuckets);
    let sysv_hash_bytes = build_sysv_hash_table(&dynsyms, 5);

    // Layout LOAD 0 (R)
    let mut cur = align_up(64 + phdr_bytes, 8);
    let off_note = cur;
    cur += OHOS_IDENT_NOTE.len() as u64;
    cur = align_up(cur, 8);
    let off_dynsym = cur;
    let size_dynsym = (dynsyms.len() * 24) as u64;
    cur += size_dynsym;
    cur = align_up(cur, 8);
    let off_gnu_hash = cur;
    cur += gnu_hash_bytes.len() as u64;
    cur = align_up(cur, 4);
    let off_sysv_hash = cur;
    cur += sysv_hash_bytes.len() as u64;
    let off_dynstr = cur;
    cur += dynstr.bytes.len() as u64;

    cur = align_up(cur, 8);
    let off_desc = cur;
    cur += IOS_BOOT_DESCRIPTOR_SIZE as u64;
    cur = align_up(cur, 8);
    let off_dyld_segs = cur;
    cur += (input.dyld_segments.len() * 24) as u64;
    cur = align_up(cur, 8);
    let off_pool_offsets = cur;
    cur += (input.objc_pool_count * 8) as u64;
    cur = align_up(cur, 8);
    let off_dyld_orig = cur;
    cur += input.dyld_original.len() as u64;
    cur = align_up(cur, 8);
    let off_objc_source = cur;
    cur += input.objc_source.len() as u64;
    let load0_end = cur;

    // Layout LOAD 1 (RW .dynamic) — aligned to 16 KiB so LOAD 0 (p_align=16K) never overlaps
    let off_dynamic = align_up(load0_end, PAGE_16K);
    let vaddr_dynamic = off_dynamic;
    let dyn_entries = 9u64;
    let size_dynamic = dyn_entries * 16;

    // Dyld + Objc + Pools mapped with vaddr == file_offset and 16 KiB alignment
    let dyld_base_vaddr = align_up(off_dynamic + size_dynamic, PAGE_16K);
    let objc_base_vaddr = align_up(dyld_base_vaddr + input.dyld_span, PAGE_16K);
    let pools_start_vaddr = align_up(objc_base_vaddr + input.objc_span, PAGE_16K);
    let pool_stride = PAGE_16K + input.objc_text_size;
    let mut pool_vaddrs = Vec::with_capacity(input.objc_pool_count);
    for i in 0..input.objc_pool_count {
        pool_vaddrs.push(pools_start_vaddr + (i as u64) * pool_stride);
    }
    let pools_end_vaddr = pools_start_vaddr + (input.objc_pool_count as u64) * pool_stride;

    for sym in &mut dynsyms[1..] {
        sym.value = match sym.name.as_str() {
            "hm_ios_boot_base" => 0,
            "hm_ios_boot_descriptor_v1" => off_desc,
            _ => 0,
        };
    }

    // Serialize HmIosBootDescriptorV1 (168 bytes)
    let mut rodata = Vec::with_capacity((load0_end - off_desc) as usize);
    rodata.extend_from_slice(&IOS_BOOT_DESCRIPTOR_MAGIC.to_le_bytes());
    rodata.extend_from_slice(&IOS_BOOT_DESCRIPTOR_ABI_VERSION.to_le_bytes());
    rodata.extend_from_slice(&(IOS_BOOT_DESCRIPTOR_SIZE as u32).to_le_bytes());
    rodata.extend_from_slice(&dyld_base_vaddr.to_le_bytes());
    rodata.extend_from_slice(&input.dyld_span.to_le_bytes());
    rodata.extend_from_slice(&input.dyld_entry_offset.to_le_bytes());
    rodata.extend_from_slice(&off_dyld_orig.to_le_bytes());
    rodata.extend_from_slice(&(input.dyld_original.len() as u64).to_le_bytes());
    rodata.extend_from_slice(&input.dyld_witness_location.to_le_bytes());
    rodata.extend_from_slice(&input.dyld_witness_target.to_le_bytes());
    rodata.extend_from_slice(&off_dyld_segs.to_le_bytes());
    rodata.extend_from_slice(&(input.dyld_segments.len() as u64).to_le_bytes());
    rodata.extend_from_slice(&objc_base_vaddr.to_le_bytes());
    rodata.extend_from_slice(&off_objc_source.to_le_bytes());
    rodata.extend_from_slice(&input.objc_file_size.to_le_bytes());
    rodata.extend_from_slice(&input.objc_text_size.to_le_bytes());
    rodata.extend_from_slice(&input.objc_span.to_le_bytes());
    rodata.extend_from_slice(&input.objc_signature_offset.to_le_bytes());
    rodata.extend_from_slice(&input.objc_signature_size.to_le_bytes());
    rodata.extend_from_slice(&input.objc_code_end.to_le_bytes());
    rodata.extend_from_slice(&(input.objc_pool_count as u64).to_le_bytes());
    rodata.extend_from_slice(&off_pool_offsets.to_le_bytes());
    assert_eq!(rodata.len(), IOS_BOOT_DESCRIPTOR_SIZE);

    pad_to(&mut rodata, (off_dyld_segs - off_desc) as usize);
    for s in &input.dyld_segments {
        rodata.extend_from_slice(&s.offset.to_le_bytes());
        rodata.extend_from_slice(&s.vm_size.to_le_bytes());
        rodata.extend_from_slice(&s.protection.to_le_bytes());
    }
    pad_to(&mut rodata, (off_pool_offsets - off_desc) as usize);
    for &pv in &pool_vaddrs {
        rodata.extend_from_slice(&pv.to_le_bytes());
    }
    pad_to(&mut rodata, (off_dyld_orig - off_desc) as usize);
    rodata.extend_from_slice(&input.dyld_original);
    pad_to(&mut rodata, (off_objc_source - off_desc) as usize);
    rodata.extend_from_slice(&input.objc_source);
    assert_eq!(rodata.len(), (load0_end - off_desc) as usize);

    // Build .dynamic
    let mut dynamic_bytes = Vec::with_capacity(size_dynamic as usize);
    write_dyn(&mut dynamic_bytes, DT_SONAME, str_soname as u64);
    write_dyn(&mut dynamic_bytes, DT_HASH, off_sysv_hash);
    write_dyn(&mut dynamic_bytes, DT_GNU_HASH, off_gnu_hash);
    write_dyn(&mut dynamic_bytes, DT_STRTAB, off_dynstr);
    write_dyn(&mut dynamic_bytes, DT_SYMTAB, off_dynsym);
    write_dyn(&mut dynamic_bytes, DT_STRSZ, dynstr.bytes.len() as u64);
    write_dyn(&mut dynamic_bytes, DT_SYMENT, 24);
    write_dyn(&mut dynamic_bytes, DT_FLAGS, DF_BIND_NOW);
    write_dyn(&mut dynamic_bytes, DT_NULL, 0);

    // Build Program Headers
    let mut phdrs = Vec::with_capacity(phnum);
    phdrs.push(Phdr {
        p_type: PT_PHDR,
        p_flags: PF_R,
        p_offset: 64,
        p_vaddr: 64,
        p_paddr: 64,
        p_filesz: phdr_bytes,
        p_memsz: phdr_bytes,
        p_align: 8,
    });
    phdrs.push(Phdr {
        p_type: PT_LOAD,
        p_flags: PF_R,
        p_offset: 0,
        p_vaddr: 0,
        p_paddr: 0,
        p_filesz: load0_end,
        p_memsz: load0_end,
        p_align: PAGE_16K,
    });
    phdrs.push(Phdr {
        p_type: PT_LOAD,
        p_flags: PF_R | PF_W,
        p_offset: off_dynamic,
        p_vaddr: vaddr_dynamic,
        p_paddr: vaddr_dynamic,
        p_filesz: size_dynamic,
        p_memsz: size_dynamic,
        p_align: PAGE_4K,
    });
    for s in &input.dyld_segments {
        let va = dyld_base_vaddr + s.offset;
        phdrs.push(Phdr {
            p_type: PT_LOAD,
            p_flags: darwin_prot_to_elf_flags(s.protection),
            p_offset: va,
            p_vaddr: va,
            p_paddr: va,
            p_filesz: s.vm_size,
            p_memsz: s.vm_size,
            p_align: PAGE_16K,
        });
    }
    phdrs.push(Phdr {
        p_type: PT_LOAD,
        p_flags: PF_R | PF_X,
        p_offset: objc_base_vaddr,
        p_vaddr: objc_base_vaddr,
        p_paddr: objc_base_vaddr,
        p_filesz: input.objc_text_size,
        p_memsz: input.objc_text_size,
        p_align: PAGE_16K,
    });
    phdrs.push(Phdr {
        p_type: PT_LOAD,
        p_flags: PF_R,
        p_offset: objc_base_vaddr + input.objc_text_size,
        p_vaddr: objc_base_vaddr + input.objc_text_size,
        p_paddr: objc_base_vaddr + input.objc_text_size,
        p_filesz: linkedit_size,
        p_memsz: linkedit_size,
        p_align: PAGE_16K,
    });
    for &pv in &pool_vaddrs {
        phdrs.push(Phdr {
            p_type: PT_LOAD,
            p_flags: PF_R | PF_W,
            p_offset: pv,
            p_vaddr: pv,
            p_paddr: pv,
            p_filesz: PAGE_16K,
            p_memsz: PAGE_16K,
            p_align: PAGE_16K,
        });
        phdrs.push(Phdr {
            p_type: PT_LOAD,
            p_flags: PF_R | PF_X,
            p_offset: pv + PAGE_16K,
            p_vaddr: pv + PAGE_16K,
            p_paddr: pv + PAGE_16K,
            p_filesz: input.objc_text_size,
            p_memsz: input.objc_text_size,
            p_align: PAGE_16K,
        });
    }
    phdrs.push(Phdr {
        p_type: PT_DYNAMIC,
        p_flags: PF_R | PF_W,
        p_offset: off_dynamic,
        p_vaddr: vaddr_dynamic,
        p_paddr: vaddr_dynamic,
        p_filesz: size_dynamic,
        p_memsz: size_dynamic,
        p_align: 8,
    });
    phdrs.push(Phdr {
        p_type: PT_GNU_STACK,
        p_flags: PF_R | PF_W,
        p_offset: 0,
        p_vaddr: 0,
        p_paddr: 0,
        p_filesz: 0,
        p_memsz: 0,
        p_align: 16,
    });
    phdrs.push(Phdr {
        p_type: PT_NOTE,
        p_flags: PF_R,
        p_offset: off_note,
        p_vaddr: off_note,
        p_paddr: off_note,
        p_filesz: OHOS_IDENT_NOTE.len() as u64,
        p_memsz: OHOS_IDENT_NOTE.len() as u64,
        p_align: 8,
    });
    assert_eq!(phdrs.len(), phnum);

    // Build Section Headers
    let mut shstrtab = StrTab::new();
    let mut shdrs = Vec::new();
    shdrs.push(Shdr {
        sh_name: 0,
        sh_type: SHT_NULL,
        sh_flags: 0,
        sh_addr: 0,
        sh_offset: 0,
        sh_size: 0,
        sh_link: 0,
        sh_info: 0,
        sh_addralign: 0,
        sh_entsize: 0,
    });
    let n_note = shstrtab.add(".note.ohos.ident");
    shdrs.push(Shdr {
        sh_name: n_note,
        sh_type: SHT_NOTE,
        sh_flags: SHF_ALLOC,
        sh_addr: off_note,
        sh_offset: off_note,
        sh_size: OHOS_IDENT_NOTE.len() as u64,
        sh_link: 0,
        sh_info: 0,
        sh_addralign: 8,
        sh_entsize: 0,
    });
    let n_dynsym = shstrtab.add(".dynsym");
    shdrs.push(Shdr {
        sh_name: n_dynsym,
        sh_type: SHT_DYNSYM,
        sh_flags: SHF_ALLOC,
        sh_addr: off_dynsym,
        sh_offset: off_dynsym,
        sh_size: size_dynsym,
        sh_link: 5,
        sh_info: 1,
        sh_addralign: 8,
        sh_entsize: 24,
    });
    let n_gnu = shstrtab.add(".gnu.hash");
    shdrs.push(Shdr {
        sh_name: n_gnu,
        sh_type: SHT_GNU_HASH,
        sh_flags: SHF_ALLOC,
        sh_addr: off_gnu_hash,
        sh_offset: off_gnu_hash,
        sh_size: gnu_hash_bytes.len() as u64,
        sh_link: 2,
        sh_info: 0,
        sh_addralign: 8,
        sh_entsize: 0,
    });
    let n_hash = shstrtab.add(".hash");
    shdrs.push(Shdr {
        sh_name: n_hash,
        sh_type: SHT_HASH,
        sh_flags: SHF_ALLOC,
        sh_addr: off_sysv_hash,
        sh_offset: off_sysv_hash,
        sh_size: sysv_hash_bytes.len() as u64,
        sh_link: 2,
        sh_info: 0,
        sh_addralign: 4,
        sh_entsize: 4,
    });
    let n_dynstr = shstrtab.add(".dynstr");
    shdrs.push(Shdr {
        sh_name: n_dynstr,
        sh_type: SHT_STRTAB,
        sh_flags: SHF_ALLOC,
        sh_addr: off_dynstr,
        sh_offset: off_dynstr,
        sh_size: dynstr.bytes.len() as u64,
        sh_link: 0,
        sh_info: 0,
        sh_addralign: 1,
        sh_entsize: 0,
    });
    let n_rodata = shstrtab.add(".rodata.hm_ios_boot");
    shdrs.push(Shdr {
        sh_name: n_rodata,
        sh_type: SHT_PROGBITS,
        sh_flags: SHF_ALLOC,
        sh_addr: off_desc,
        sh_offset: off_desc,
        sh_size: rodata.len() as u64,
        sh_link: 0,
        sh_info: 0,
        sh_addralign: 8,
        sh_entsize: 0,
    });
    let n_dyn = shstrtab.add(".dynamic");
    shdrs.push(Shdr {
        sh_name: n_dyn,
        sh_type: SHT_DYNAMIC,
        sh_flags: SHF_ALLOC | SHF_WRITE,
        sh_addr: vaddr_dynamic,
        sh_offset: off_dynamic,
        sh_size: size_dynamic,
        sh_link: 5,
        sh_info: 0,
        sh_addralign: 8,
        sh_entsize: 16,
    });
    for (i, s) in input.dyld_segments.iter().enumerate() {
        let n = shstrtab.add(&format!(".hm_dyld_{i}"));
        let mut flags = SHF_ALLOC;
        if s.protection & 2 != 0 {
            flags |= SHF_WRITE;
        }
        if s.protection & 4 != 0 {
            flags |= SHF_EXECINSTR;
        }
        let va = dyld_base_vaddr + s.offset;
        shdrs.push(Shdr {
            sh_name: n,
            sh_type: SHT_PROGBITS,
            sh_flags: flags,
            sh_addr: va,
            sh_offset: va,
            sh_size: s.vm_size,
            sh_link: 0,
            sh_info: 0,
            sh_addralign: PAGE_16K,
            sh_entsize: 0,
        });
    }
    let n_objc_text = shstrtab.add(".hm_objc_image_text");
    shdrs.push(Shdr {
        sh_name: n_objc_text,
        sh_type: SHT_PROGBITS,
        sh_flags: SHF_ALLOC | SHF_EXECINSTR,
        sh_addr: objc_base_vaddr,
        sh_offset: objc_base_vaddr,
        sh_size: input.objc_text_size,
        sh_link: 0,
        sh_info: 0,
        sh_addralign: PAGE_16K,
        sh_entsize: 0,
    });
    let n_objc_link = shstrtab.add(".hm_objc_image_linkedit");
    shdrs.push(Shdr {
        sh_name: n_objc_link,
        sh_type: SHT_PROGBITS,
        sh_flags: SHF_ALLOC,
        sh_addr: objc_base_vaddr + input.objc_text_size,
        sh_offset: objc_base_vaddr + input.objc_text_size,
        sh_size: linkedit_size,
        sh_link: 0,
        sh_info: 0,
        sh_addralign: PAGE_16K,
        sh_entsize: 0,
    });
    for (i, &pv) in pool_vaddrs.iter().enumerate() {
        let n_data = shstrtab.add(&format!(".hm_objc_pool_{i}_data"));
        shdrs.push(Shdr {
            sh_name: n_data,
            sh_type: SHT_PROGBITS,
            sh_flags: SHF_ALLOC | SHF_WRITE,
            sh_addr: pv,
            sh_offset: pv,
            sh_size: PAGE_16K,
            sh_link: 0,
            sh_info: 0,
            sh_addralign: PAGE_16K,
            sh_entsize: 0,
        });
        let n_text = shstrtab.add(&format!(".hm_objc_pool_{i}_text"));
        shdrs.push(Shdr {
            sh_name: n_text,
            sh_type: SHT_PROGBITS,
            sh_flags: SHF_ALLOC | SHF_EXECINSTR,
            sh_addr: pv + PAGE_16K,
            sh_offset: pv + PAGE_16K,
            sh_size: input.objc_text_size,
            sh_link: 0,
            sh_info: 0,
            sh_addralign: PAGE_16K,
            sh_entsize: 0,
        });
    }
    let off_shstrtab = pools_end_vaddr;
    let n_shstrtab = shstrtab.add(".shstrtab");
    let shstrndx = shdrs.len() as u16;
    shdrs.push(Shdr {
        sh_name: n_shstrtab,
        sh_type: SHT_STRTAB,
        sh_flags: 0,
        sh_addr: 0,
        sh_offset: off_shstrtab,
        sh_size: shstrtab.bytes.len() as u64,
        sh_link: 0,
        sh_info: 0,
        sh_addralign: 1,
        sh_entsize: 0,
    });
    let off_shdrs = align_up(off_shstrtab + shstrtab.bytes.len() as u64, 8);
    let final_size = off_shdrs + (shdrs.len() * 64) as u64;

    let mut elf = Vec::with_capacity(final_size as usize);
    write_ehdr(&mut elf, 64, off_shdrs, phdrs.len() as u16, shdrs.len() as u16, shstrndx);
    for p in &phdrs {
        p.write_to(&mut elf);
    }
    pad_to(&mut elf, off_note as usize);
    elf.extend_from_slice(&OHOS_IDENT_NOTE);
    pad_to(&mut elf, off_dynsym as usize);
    for sym in &dynsyms {
        write_sym(&mut elf, sym);
    }
    pad_to(&mut elf, off_gnu_hash as usize);
    elf.extend_from_slice(&gnu_hash_bytes);
    pad_to(&mut elf, off_sysv_hash as usize);
    elf.extend_from_slice(&sysv_hash_bytes);
    pad_to(&mut elf, off_dynstr as usize);
    elf.extend_from_slice(&dynstr.bytes);
    pad_to(&mut elf, off_desc as usize);
    elf.extend_from_slice(&rodata);
    pad_to(&mut elf, off_dynamic as usize);
    elf.extend_from_slice(&dynamic_bytes);
    for s in &input.dyld_segments {
        let va = dyld_base_vaddr + s.offset;
        pad_to(&mut elf, va as usize);
        elf.extend_from_slice(&s.bytes);
    }
    pad_to(&mut elf, objc_base_vaddr as usize);
    elf.extend_from_slice(&input.objc_text);
    elf.extend_from_slice(&input.objc_linkedit);
    for &pv in &pool_vaddrs {
        pad_to(&mut elf, pv as usize);
        elf.resize(elf.len() + PAGE_16K as usize, 0);
        elf.extend_from_slice(&input.objc_text);
    }
    pad_to(&mut elf, off_shstrtab as usize);
    elf.extend_from_slice(&shstrtab.bytes);
    pad_to(&mut elf, off_shdrs as usize);
    for sh in &shdrs {
        sh.write_to(&mut elf);
    }
    assert_eq!(elf.len() as u64, final_size);
    Ok(elf)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u16le(b: &[u8], off: usize) -> u16 {
        u16::from_le_bytes(b[off..off + 2].try_into().unwrap())
    }
    fn u32le(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes(b[off..off + 4].try_into().unwrap())
    }
    fn u64le(b: &[u8], off: usize) -> u64 {
        u64::from_le_bytes(b[off..off + 8].try_into().unwrap())
    }

    #[test]
    fn builds_valid_ohos_target_elf64_without_clang() {
        let mut text = vec![0u8; 0x4000];
        // mov w0, #42; ret at offset 0x100
        text[0x100..0x104].copy_from_slice(&0x5280_0540u32.to_le_bytes());
        text[0x104..0x108].copy_from_slice(&0xd65f_03c0u32.to_le_bytes());
        let data = vec![0xaa; 0x4000];

        let input = TargetElfInput {
            span: 0x8000,
            entry_offset: 0x100,
            entry_original_word: 0x5280_0540,
            entry_replay_kind: 0,
            entry_witness_installed: 0,
            entry_witness_instruction: 0xd43f_ffc0,
            swift_vwt_address_brk: 0xd42a_0020,
            segments: vec![
                TargetSegmentData {
                    offset: 0,
                    vm_size: 0x4000,
                    protection: 5, // R|X
                    bytes: text,
                },
                TargetSegmentData {
                    offset: 0x4000,
                    vm_size: 0x4000,
                    protection: 3, // R|W
                    bytes: data,
                },
            ],
            swift_vwt_address_sites: vec![],
            swift_local_types: vec![],
            swift_local_conformances: vec![],
            swift_value_witness_loads: vec![],
            swift_opaques: vec![],
            swift_witnesses: vec![],
            swift_abi_references: vec![],
            objc_runtime_symbols: vec![("_objc_getClass".into(), 0x1234)],
            scene_idle_ranges: vec![(0x1000, 0x2000)],
            swift_abi_auth_sites: vec![],
            objc_cache_uuid: [0x11; 16],
            objc_pointers: vec![(0x4000, 0x100, 0, 0)],
            embedded_dylibs: vec![],
            cache_overlays: vec![],
        };

        let elf = build_target_elf("libhm_target_guest_demo_12345678.so", &input).unwrap();
        assert_eq!(&elf[0..4], b"\x7fELF");
        assert_eq!(elf[4], 2); // ELF64
        assert_eq!(u16le(&elf, 16), ET_DYN);
        assert_eq!(u16le(&elf, 18), EM_AARCH64);

        let phoff = u64le(&elf, 32) as usize;
        let phnum = u16le(&elf, 56) as usize;
        let mut loads = Vec::new();
        for i in 0..phnum {
            let p = phoff + i * 56;
            let p_type = u32le(&elf, p);
            let p_flags = u32le(&elf, p + 4);
            let p_offset = u64le(&elf, p + 8);
            let p_vaddr = u64le(&elf, p + 16);
            let p_filesz = u64le(&elf, p + 32);
            if p_type == PT_LOAD {
                assert_ne!(p_flags & (PF_W | PF_X), PF_W | PF_X, "W^X violated");
                assert_eq!(p_offset % PAGE_4K, p_vaddr % PAGE_4K);
                loads.push((p_flags, p_offset, p_vaddr, p_filesz));
            }
        }
        assert_eq!(loads[0].2, 0, "zeroBase required by signed_guest_view");
        assert_eq!(loads.len(), 5);
        // Check target __TEXT bytes landed intact inside the executable PT_LOAD
        let text_load = loads[3];
        assert_eq!(text_load.0, PF_R | PF_X);
        assert_eq!(text_load.1 % PAGE_16K, 0);
        let entry_file = text_load.1 as usize + 0x100;
        assert_eq!(u32le(&elf, entry_file), 0x5280_0540);
        assert_eq!(u32le(&elf, entry_file + 4), 0xd65f_03c0);
    }

    #[test]
    fn builds_valid_ohos_target_elf64_with_embedded_dylibs() {
        let input = TargetElfInput {
            span: 0x4000,
            entry_offset: 0,
            entry_original_word: 0xd65f_03c0,
            entry_replay_kind: 0,
            entry_witness_installed: 0,
            entry_witness_instruction: 0xd43f_ffc0,
            swift_vwt_address_brk: 0xd42a_0020,
            segments: vec![TargetSegmentData {
                offset: 0,
                vm_size: 0x4000,
                protection: 5,
                bytes: vec![0x11; 0x4000],
            }],
            swift_vwt_address_sites: vec![],
            swift_local_types: vec![],
            swift_local_conformances: vec![],
            swift_value_witness_loads: vec![],
            swift_opaques: vec![],
            swift_witnesses: vec![],
            swift_abi_references: vec![],
            objc_runtime_symbols: vec![],
            scene_idle_ranges: vec![],
            swift_abi_auth_sites: vec![],
            objc_cache_uuid: [0x22; 16],
            objc_pointers: vec![],
            embedded_dylibs: vec![EmbeddedDylibData {
                relative_path: "Frameworks/Foo.framework/Foo".into(),
                span: 0x8000,
                file_size: 0x8000,
                slice_offset: 0,
                signature_offset: 0x7000,
                signature_size: 0x400,
                code_end: 0x7000,
                segments: vec![
                    EmbeddedDylibSegmentData {
                        vm_offset: 0,
                        vm_size: 0x4000,
                        file_offset: 0,
                        file_size: 0x4000,
                        protection: 5, // R|X
                        bytes: vec![0x55; 0x4000],
                    },
                    EmbeddedDylibSegmentData {
                        vm_offset: 0x4000,
                        vm_size: 0x4000,
                        file_offset: 0x4000,
                        file_size: 0x4000,
                        protection: 3, // R|W
                        bytes: vec![0x66; 0x4000],
                    },
                ],
            }],
            cache_overlays: vec![],
        };

        let elf = build_target_elf("libhm_target_guest_fw_12345678.so", &input).unwrap();
        let phoff = u64le(&elf, 32) as usize;
        let phnum = u16le(&elf, 56) as usize;
        let mut loads = Vec::new();
        for i in 0..phnum {
            let p = phoff + i * 56;
            if u32le(&elf, p) == PT_LOAD {
                let p_flags = u32le(&elf, p + 4);
                let p_offset = u64le(&elf, p + 8);
                let p_vaddr = u64le(&elf, p + 16);
                let p_filesz = u64le(&elf, p + 32);
                assert_ne!(p_flags & (PF_W | PF_X), PF_W | PF_X);
                loads.push((p_flags, p_offset, p_vaddr, p_filesz));
            }
        }
        // R, RX(.text), RW(relro/dyn/got), target __TEXT, dylib __TEXT, dylib __DATA
        assert_eq!(loads.len(), 6);
        let rw_off = loads[2].1 as usize;
        // Verify HmTargetDescriptor.structSize == 272 and embeddedDylibCount == 1
        assert_eq!(u32le(&elf, rw_off + 4), 272);
        let emb_ptr = u64le(&elf, rw_off + 256) as usize;
        let emb_count = u64le(&elf, rw_off + 264);
        assert_eq!(emb_count, 1);
        // Verify HmEmbeddedDylibDescriptor fields
        let rel_path_off = u64le(&elf, emb_ptr) as usize;
        assert_eq!(
            &elf[rel_path_off..rel_path_off + 28],
            b"Frameworks/Foo.framework/Foo"
        );
        let dylib_img_off = u64le(&elf, emb_ptr + 8) as usize;
        assert_eq!(dylib_img_off as u64, loads[4].2);
        assert_eq!(elf[dylib_img_off], 0x55);
        assert_eq!(elf[dylib_img_off + 0x4000], 0x66);
        assert_eq!(u64le(&elf, emb_ptr + 64), 2); // segmentCount
    }

    #[test]
    fn streams_valid_ohos_cache_elf64_without_clang() {
        let dir = std::env::temp_dir().join(format!("hm-elf-cache-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let p0 = dir.join("piece0.bin");
        let p1 = dir.join("piece1.bin");
        std::fs::write(&p0, vec![0x42u8; 0x4000]).unwrap();
        std::fs::write(&p1, vec![0x99u8; 0x4000]).unwrap();
        let out = dir.join("libhm_ioscache.so");

        let summary = write_cache_elf(
            &out,
            "libhm_ioscache.so",
            b"HMCACHE3descriptor",
            b"DATA",
            0x20000,
            1,
            2,
            &[
                CacheElfPiece {
                    cache_offset: 0,
                    size: 0x4000,
                    protection: 5,
                    path: p0.clone(),
                },
                CacheElfPiece {
                    cache_offset: 0x8000,
                    size: 0x4000,
                    protection: 1,
                    path: p1.clone(),
                },
            ],
        )
        .unwrap();

        let elf = std::fs::read(&out).unwrap();
        assert_eq!(elf.len() as u64, summary.file_size);
        assert_eq!(&elf[0..4], b"\x7fELF");
        assert_eq!(u16le(&elf, 16), ET_DYN);
        assert_eq!(u16le(&elf, 18), EM_AARCH64);
        assert!(summary.cache_start.is_multiple_of(PAGE_16K));

        // Verify hm_ios_cache_part_count symbol is exported and equals 2.
        let shoff = u64le(&elf, 40) as usize;
        let dynsym_off = u64le(&elf, shoff + 2 * 64 + 24) as usize;
        let dynsym_sz = u64le(&elf, shoff + 2 * 64 + 32) as usize;
        let dynstr_off = u64le(&elf, shoff + 5 * 64 + 24) as usize;
        let dynstr_sz = u64le(&elf, shoff + 5 * 64 + 32) as usize;
        let dynstr_bytes = &elf[dynstr_off..dynstr_off + dynstr_sz];
        let mut part_count_val = None;
        for sym_i in 0..(dynsym_sz / 24) {
            let s = dynsym_off + sym_i * 24;
            let st_name = u32le(&elf, s) as usize;
            let st_value = u64le(&elf, s + 8) as usize;
            let end = dynstr_bytes[st_name..]
                .iter()
                .position(|&c| c == 0)
                .map(|p| st_name + p)
                .unwrap();
            if &dynstr_bytes[st_name..end] == b"hm_ios_cache_part_count" {
                part_count_val = Some(u64le(&elf, st_value));
            }
        }
        assert_eq!(part_count_val, Some(2));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn streams_valid_ohos_cache_ext_elf64_with_16k_alignment() {
        let dir = std::env::temp_dir().join(format!("hm-elf-cache-ext-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p0 = dir.join("ext0.bin");
        let p1 = dir.join("ext1.bin");
        std::fs::write(&p0, vec![0xaau8; PAGE_16K as usize]).unwrap();
        std::fs::write(&p1, vec![0xbbu8; (PAGE_16K * 2) as usize]).unwrap();
        let out = dir.join("libhm_ioscache_p2.so");
        let uuid: [u8; 16] = [
            0x55, 0xc7, 0x2a, 0x0a, 0x0b, 0xfa, 0x3c, 0xd1, 0xb1, 0x8c, 0xa8, 0x3f, 0xf3, 0x41,
            0x1a, 0xc3,
        ];

        write_cache_ext_elf(
            &out,
            "libhm_ioscache_p2.so",
            2,
            uuid,
            &[
                CacheElfPiece {
                    cache_offset: 0x0010_0000,
                    size: PAGE_16K,
                    protection: 5,
                    path: p0,
                },
                CacheElfPiece {
                    cache_offset: 0x0050_0000,
                    size: PAGE_16K * 2,
                    protection: 5,
                    path: p1,
                },
            ],
        )
        .unwrap();

        let elf = std::fs::read(&out).unwrap();
        assert_eq!(&elf[0..4], b"\x7fELF");
        assert_eq!(u16le(&elf, 16), ET_DYN);
        assert_eq!(u16le(&elf, 18), EM_AARCH64);

        let phoff = u64le(&elf, 32) as usize;
        let phnum = u16le(&elf, 56) as usize;
        let mut rx_loads = Vec::new();
        for i in 0..phnum {
            let p = phoff + i * 56;
            if u32le(&elf, p) == PT_LOAD {
                let p_flags = u32le(&elf, p + 4);
                let p_offset = u64le(&elf, p + 8);
                let p_vaddr = u64le(&elf, p + 16);
                let p_filesz = u64le(&elf, p + 32);
                let p_memsz = u64le(&elf, p + 40);
                let p_align = u64le(&elf, p + 48);
                assert_ne!(p_flags & (PF_W | PF_X), PF_W | PF_X);
                assert_eq!(p_offset % p_align, p_vaddr % p_align);
                if p_flags == (PF_R | PF_X) {
                    rx_loads.push((p_offset, p_vaddr, p_filesz, p_memsz, p_align));
                }
            }
        }
        assert_eq!(rx_loads.len(), 1, "overflow ELF must have a single RX PT_LOAD");
        let (rx_off, rx_va, rx_fs, rx_ms, rx_align) = rx_loads[0];
        assert_eq!(rx_off % PAGE_16K, 0);
        assert_eq!(rx_va % PAGE_16K, 0);
        assert_eq!(rx_off, rx_va);
        assert_eq!(rx_fs, PAGE_16K * 3);
        assert_eq!(rx_ms, PAGE_16K * 3);
        assert_eq!(rx_align, PAGE_16K);

        // Locate hm_ios_cache_ext_v1 symbol and verify HmCacheExtHeaderV1 + entries
        let shoff = u64le(&elf, 40) as usize;
        let dynsym_off = u64le(&elf, shoff + 2 * 64 + 24) as usize;
        let dynsym_sz = u64le(&elf, shoff + 2 * 64 + 32) as usize;
        let dynstr_off = u64le(&elf, shoff + 5 * 64 + 24) as usize;
        let dynstr_sz = u64le(&elf, shoff + 5 * 64 + 32) as usize;
        let dynstr_bytes = &elf[dynstr_off..dynstr_off + dynstr_sz];
        let mut ext_off = None;
        for sym_i in 0..(dynsym_sz / 24) {
            let s = dynsym_off + sym_i * 24;
            let st_name = u32le(&elf, s) as usize;
            let st_shndx = u16le(&elf, s + 6);
            let st_value = u64le(&elf, s + 8) as usize;
            let end = dynstr_bytes[st_name..]
                .iter()
                .position(|&c| c == 0)
                .map(|p| st_name + p)
                .unwrap();
            if &dynstr_bytes[st_name..end] == b"hm_ios_cache_ext_v1" {
                assert_ne!(st_shndx, 0);
                ext_off = Some(st_value);
            }
        }
        let h = ext_off.expect("hm_ios_cache_ext_v1 symbol missing");
        assert_eq!(u64le(&elf, h), HM_CACHE_EXT_MAGIC_V1);
        assert_eq!(u32le(&elf, h + 8), HM_CACHE_EXT_VERSION_V1);
        assert_eq!(u32le(&elf, h + 12), 2);
        assert_eq!(&elf[h + 16..h + 32], &uuid);
        assert_eq!(u64le(&elf, h + 32), 2);

        // Entry 0
        let e0 = h + 40;
        assert_eq!(u64le(&elf, e0), 0x0010_0000);
        assert_eq!(u64le(&elf, e0 + 8), rx_off);
        assert_eq!(u64le(&elf, e0 + 16), PAGE_16K);
        assert!(elf[rx_off as usize..(rx_off + PAGE_16K) as usize]
            .iter()
            .all(|&b| b == 0xaa));

        // Entry 1
        let e1 = e0 + 24;
        assert_eq!(u64le(&elf, e1), 0x0050_0000);
        assert_eq!(u64le(&elf, e1 + 8), rx_off + PAGE_16K);
        assert_eq!(u64le(&elf, e1 + 16), PAGE_16K * 2);
        assert!(
            elf[(rx_off + PAGE_16K) as usize..(rx_off + PAGE_16K * 3) as usize]
                .iter()
                .all(|&b| b == 0xbb)
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn merges_contiguous_same_perm_cache_pt_loads() {
        let dir = std::env::temp_dir().join(format!(
            "hm_elf_cache_merge_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p0 = dir.join("p0.bin");
        let p1 = dir.join("p1.bin");
        let p2 = dir.join("p2.bin");
        let p3 = dir.join("p3.bin");
        std::fs::write(&p0, vec![0x11u8; 0x4000]).unwrap();
        std::fs::write(&p1, vec![0x22u8; 0x4000]).unwrap();
        std::fs::write(&p2, vec![0x33u8; 0x4000]).unwrap();
        std::fs::write(&p3, vec![0x44u8; 0x4000]).unwrap();
        let out = dir.join("libhm_ioscache.so");

        // p0 (0x0000, RX) + p1 (0x4000, RX) -> merged into 1 PT_LOAD (size 0x8000)
        // p2 (0x8000, R)                    -> different perm, NOT merged
        // p3 (0x10000, R)                   -> VA gap (0x4000), NOT merged
        let summary = write_cache_elf(
            &out,
            "libhm_ioscache.so",
            b"HMCACHE3descriptor",
            b"DATA",
            0x20000,
            1,
            1,
            &[
                CacheElfPiece {
                    cache_offset: 0x0,
                    size: 0x4000,
                    protection: 5,
                    path: p0,
                },
                CacheElfPiece {
                    cache_offset: 0x4000,
                    size: 0x4000,
                    protection: 5,
                    path: p1,
                },
                CacheElfPiece {
                    cache_offset: 0x8000,
                    size: 0x4000,
                    protection: 1,
                    path: p2,
                },
                CacheElfPiece {
                    cache_offset: 0x10000,
                    size: 0x4000,
                    protection: 1,
                    path: p3,
                },
            ],
        )
        .unwrap();

        let elf = std::fs::read(&out).unwrap();
        let phoff = u64::from_le_bytes(elf[32..40].try_into().unwrap()) as usize;
        let phentsize = u16le(&elf, 54) as usize;
        let phnum = u16le(&elf, 56) as usize;
        let mut piece_loads = Vec::new();
        for i in 0..phnum {
            let base = phoff + i * phentsize;
            let p_type = u32::from_le_bytes(elf[base..base + 4].try_into().unwrap());
            if p_type != PT_LOAD {
                continue;
            }
            let p_flags = u32::from_le_bytes(elf[base + 4..base + 8].try_into().unwrap());
            let p_offset = u64::from_le_bytes(elf[base + 8..base + 16].try_into().unwrap());
            let p_vaddr = u64::from_le_bytes(elf[base + 16..base + 24].try_into().unwrap());
            let p_filesz = u64::from_le_bytes(elf[base + 32..base + 40].try_into().unwrap());
            if p_vaddr >= summary.cache_start && p_filesz > 0 {
                piece_loads.push((p_flags, p_offset, p_vaddr, p_filesz));
            }
        }
        assert_eq!(piece_loads.len(), 3, "expected 4 pieces to coalesce into 3 PT_LOADs");
        // First merged RX load covers p0 + p1 contiguously with exact bytes.
        assert_eq!(piece_loads[0].0, PF_R | PF_X);
        assert_eq!(piece_loads[0].2, summary.cache_start);
        assert_eq!(piece_loads[0].3, 0x8000);
        let merged_off = piece_loads[0].1 as usize;
        assert!(elf[merged_off..merged_off + 0x4000].iter().all(|&b| b == 0x11));
        assert!(elf[merged_off + 0x4000..merged_off + 0x8000].iter().all(|&b| b == 0x22));
        // Second load (p2) is R at +0x8000.
        assert_eq!(piece_loads[1].0, PF_R);
        assert_eq!(piece_loads[1].2, summary.cache_start + 0x8000);
        assert_eq!(piece_loads[1].3, 0x4000);
        // Third load (p3) is R at +0x10000 (not merged due to VA gap).
        assert_eq!(piece_loads[2].0, PF_R);
        assert_eq!(piece_loads[2].2, summary.cache_start + 0x10000);
        assert_eq!(piece_loads[2].3, 0x4000);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn builds_valid_ohos_iosboot_elf64_without_clang() {
        let input = IosBootElfInput {
            dyld_span: 0x8000,
            dyld_entry_offset: 0x100,
            dyld_witness_location: 0x4010,
            dyld_witness_target: 0x200,
            dyld_original: vec![0x77; 128],
            dyld_segments: vec![
                IosBootSegmentData {
                    offset: 0,
                    vm_size: 0x4000,
                    protection: 5,
                    bytes: vec![0x11; 0x4000],
                },
                IosBootSegmentData {
                    offset: 0x4000,
                    vm_size: 0x4000,
                    protection: 3,
                    bytes: vec![0x22; 0x4000],
                },
            ],
            objc_source: vec![0x88; 256],
            objc_text: vec![0x33; (3 * PAGE_16K) as usize],
            objc_linkedit: vec![0x44; (2 * PAGE_16K) as usize],
            objc_file_size: 256,
            objc_text_size: 3 * PAGE_16K,
            objc_span: 5 * PAGE_16K,
            objc_signature_offset: 0xc0,
            objc_signature_size: 0x40,
            objc_code_end: 0xc0,
            objc_pool_count: 8,
        };
        let elf = build_iosboot_elf("libhm_iosboot.so", &input).unwrap();
        assert_eq!(&elf[0..4], b"\x7fELF");
        assert_eq!(u16le(&elf, 16), ET_DYN);
        assert_eq!(u16le(&elf, 18), EM_AARCH64);

        let phoff = u64le(&elf, 32) as usize;
        let phnum = u16le(&elf, 56) as usize;
        let mut loads = Vec::new();
        for i in 0..phnum {
            let p = phoff + i * 56;
            if u32le(&elf, p) == PT_LOAD {
                let p_flags = u32le(&elf, p + 4);
                let p_offset = u64le(&elf, p + 8);
                let p_vaddr = u64le(&elf, p + 16);
                let p_filesz = u64le(&elf, p + 32);
                assert_ne!(p_flags & (PF_W | PF_X), PF_W | PF_X);
                assert_eq!(p_offset % PAGE_4K, p_vaddr % PAGE_4K);
                loads.push((p_flags, p_offset, p_vaddr, p_filesz));
            }
        }
        // R, RW(.dynamic), 2 dyld segs, 2 objc segs, 8*2 pool segs = 22 PT_LOADs
        assert_eq!(loads.len(), 22);
        assert_eq!(loads[0].2, 0, "hm_ios_boot_base must be vaddr 0");

        // Locate hm_ios_boot_descriptor_v1 from .dynsym and verify fields
        let shoff = u64le(&elf, 40) as usize;
        let shnum = u16le(&elf, 60) as usize;
        let dynsym_off = u64le(&elf, shoff + 2 * 64 + 24) as usize;
        let dynsym_sz = u64le(&elf, shoff + 2 * 64 + 32) as usize;
        let dynstr_off = u64le(&elf, shoff + 5 * 64 + 24) as usize;
        let dynstr_sz = u64le(&elf, shoff + 5 * 64 + 32) as usize;
        assert!(shnum >= 8);
        let dynstr_bytes = &elf[dynstr_off..dynstr_off + dynstr_sz];
        let mut desc_off = None;
        let mut base_sym = None;
        for sym_i in 0..(dynsym_sz / 24) {
            let s = dynsym_off + sym_i * 24;
            let st_name = u32le(&elf, s) as usize;
            let st_shndx = u16le(&elf, s + 6);
            let st_value = u64le(&elf, s + 8) as usize;
            let end = dynstr_bytes[st_name..]
                .iter()
                .position(|&c| c == 0)
                .map(|p| st_name + p)
                .unwrap();
            if &dynstr_bytes[st_name..end] == b"hm_ios_boot_descriptor_v1" {
                assert_ne!(st_shndx, 0, "descriptor symbol must not be SHN_UNDEF");
                desc_off = Some(st_value);
            } else if &dynstr_bytes[st_name..end] == b"hm_ios_boot_base" {
                assert_ne!(st_shndx, 0, "hm_ios_boot_base must not be SHN_UNDEF");
                base_sym = Some(st_value);
            }
        }
        assert_eq!(base_sym, Some(0), "hm_ios_boot_base must resolve to vaddr 0");
        let d = desc_off.expect("hm_ios_boot_descriptor_v1 symbol missing");
        assert_eq!(u64le(&elf, d), IOS_BOOT_DESCRIPTOR_MAGIC);
        assert_eq!(u32le(&elf, d + 8), IOS_BOOT_DESCRIPTOR_ABI_VERSION);
        assert_eq!(u32le(&elf, d + 12), IOS_BOOT_DESCRIPTOR_SIZE as u32);
        let dyld_va = u64le(&elf, d + 16) as usize;
        assert_eq!(dyld_va as u64, loads[2].2);
        assert_eq!(elf[dyld_va], 0x11);
        assert_eq!(elf[dyld_va + 0x4000], 0x22);
        let objc_va = u64le(&elf, d + 88) as usize;
        assert_eq!(elf[objc_va], 0x33);
        assert_eq!(elf[objc_va + (3 * PAGE_16K) as usize], 0x44);
        let pool_offsets_off = u64le(&elf, d + 160) as usize;
        let pool0_va = u64le(&elf, pool_offsets_off) as usize;
        assert_eq!(elf[pool0_va + PAGE_16K as usize], 0x33);
    }
}
