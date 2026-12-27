//! Zero-`hdiutil`, cross-platform IPSW / UDIF DMG / read-only APFS reader
//! plus dual-source (IPSW + auto-detected Xcode Simulator) system resource extractor.
//!
//! Eliminates both macOS `hdiutil` and hardcoded Xcode Simulator paths while still
//! letting developers optionally accelerate font/CoreEmoji/`default.metallib`
//! extraction from locally installed Xcode Simulators when present.

use super::Result;
use flate2::read::ZlibDecoder;
pub use apfs;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// System resources that can come from either an IPSW firmware image or an
/// installed Xcode Simulator RuntimeRoot of the matching iOS major version.
pub const COMMON_SYSTEM_RESOURCE_FILES: &[&str] = &[
    // Core CJK, UI, Monospace & Emoji fonts
    "System/Library/PrivateFrameworks/FontServices.framework/CorePrivate/PingFangUI.ttc",
    "System/Library/Fonts/Core/ADTNumeric.ttc",
    "System/Library/Fonts/Core/SFUI.ttf",
    "System/Library/Fonts/Core/SFUIItalic.ttf",
    "System/Library/Fonts/Core/SFUIMono.ttf",
    "System/Library/Fonts/Core/SFUIMonoItalic.ttf",
    "System/Library/Fonts/Core/SFUISymbols-Regular.otf",
    "System/Library/Fonts/AppFonts/LockClock.ttf",
    "System/Library/Fonts/Core/SFCompact.ttf",
    "System/Library/Fonts/Core/SFCompactItalic.ttf",
    "System/Library/Fonts/Core/SFCompactRounded.ttf",
    "System/Library/Fonts/Core/NewYork.ttf",
    "System/Library/Fonts/Core/NewYorkItalic.ttf",
    "System/Library/Fonts/CoreUI/SFUIRounded.ttf",
    "System/Library/Fonts/CoreUI/SFUISoft.ttc",
    "System/Library/Fonts/CoreUI/Menlo.ttc",
    "System/Library/Fonts/Core/Courier.ttc",
    "System/Library/Fonts/Core/CourierNew.ttf",
    "System/Library/Fonts/Core/CourierNewBold.ttf",
    "System/Library/Fonts/Core/CourierNewItalic.ttf",
    "System/Library/Fonts/Core/CourierNewBoldItalic.ttf",
    "System/Library/Fonts/Core/Helvetica.ttc",
    "System/Library/Fonts/Core/HelveticaNeue.ttc",
    "System/Library/Fonts/Core/HelveticaNeueExtras.ttc",
    "System/Library/Fonts/Core/HelveticaNeueInterface.ttc",
    "System/Library/Fonts/Core/Avenir.ttc",
    "System/Library/Fonts/Core/AvenirNext.ttc",
    "System/Library/Fonts/Core/Futura.ttc",
    "System/Library/Fonts/Core/TimesNewRoman.ttf",
    "System/Library/Fonts/Core/TimesNewRomanBold.ttf",
    "System/Library/Fonts/Core/TimesNewRomanItalic.ttf",
    "System/Library/Fonts/Core/TimesNewRomanBoldItalic.ttf",
    "System/Library/Fonts/CoreUI/AmericanTypewriter.ttc",
    "System/Library/Fonts/CoreUI/Baskerville.ttc",
    "System/Library/Fonts/CoreUI/TrebuchetMS.ttf",
    "System/Library/Fonts/CoreUI/TrebuchetMSBold.ttf",
    "System/Library/Fonts/CoreUI/TrebuchetMSItalic.ttf",
    "System/Library/Fonts/CoreUI/TrebuchetMSBoldItalic.ttf",
    "System/Library/Fonts/Core/DINAlternate-bold.ttf",
    "System/Library/Fonts/Core/DINCondensed-bold.ttf",
    // Symbols, Math, Box-Drawing & Fallbacks
    "System/Library/Fonts/Core/AppleSymbols.ttf",
    "System/Library/Fonts/Core/CJKSymbolsFallback.ttc",
    "System/Library/Fonts/Core/Symbol.ttf",
    "System/Library/Fonts/Core/ZapfDingbats.ttf",
    "System/Library/Fonts/Core/Fallback.ttf",
    "System/Library/Fonts/Core/LastResort.otf",
    "System/Library/Fonts/CoreAddition/AppleColorEmoji-160px.ttc",
    "System/Library/Fonts/CoreAddition/STIXGeneral.otf",
    "System/Library/Fonts/CoreAddition/STIXGeneralBol.otf",
    "System/Library/Fonts/CoreAddition/STIXGeneralBolIta.otf",
    "System/Library/Fonts/CoreAddition/STIXGeneralItalic.otf",
    "System/Library/Fonts/Core/SFArabic.ttf",
    "System/Library/Fonts/Core/SFHebrew.ttf",
    "System/Library/Fonts/Core/GeezaPro.ttc",
    "System/Library/Fonts/Core/Thonburi.ttc",
    "System/Library/Fonts/Core/ThonburiUI.ttc",
    // CoreText / FontServices metadata
    "System/Library/PrivateFrameworks/FontServices.framework/Info.plist",
    "System/Library/PrivateFrameworks/FontServices.framework/FontAssetInfo.plist",
    "System/Library/Frameworks/CoreText.framework/Info.plist",
    "System/Library/Frameworks/CoreText.framework/FontNames.loctable",
    "System/Library/Frameworks/CoreText.framework/Localizable.loctable",
    // CoreEmoji & QuartzCore Metal shaders
    "System/Library/PrivateFrameworks/CoreEmoji.framework/Info.plist",
    "System/Library/PrivateFrameworks/CoreEmoji.framework/Emoticons.dat",
    "System/Library/PrivateFrameworks/CoreEmoji.framework/LocaleData-en.dat",
    "System/Library/PrivateFrameworks/CoreEmoji.framework/emoji.bitmap",
    "System/Library/PrivateFrameworks/CoreEmoji.framework/emoji.dat",
    "System/Library/PrivateFrameworks/CoreEmoji.framework/emojimeta.dat",
    "System/Library/PrivateFrameworks/CoreEmoji.framework/equivalences.plist",
    "System/Library/PrivateFrameworks/CoreEmoji.framework/monochrome_symbol.dat",
    "System/Library/PrivateFrameworks/CoreEmoji.framework/monochrome_symbolmeta.dat",
    "System/Library/Frameworks/QuartzCore.framework/default.metallib",
    // POSIX locale table
    "usr/share/locale/UTF-8/LC_CTYPE",
];

/// Optional/extended static resource trees staged when available in IPSW/firmware.
pub const COMMON_SYSTEM_RESOURCE_TREES: &[&str] = &[
    "System/Library/Fonts/UnicodeSupport",
    "usr/share/zoneinfo.default",
    "usr/share/icu",
];

/// Build-locked firmware resources that MUST match the exact `ProductBuildVersion`
/// of the guest `dyld_shared_cache` (staging mismatched SFSymbols stalls scene bring-up).
pub const BUILD_LOCKED_RESOURCE_FILES: &[&str] = &[
    "usr/lib/dyld",
    "usr/lib/libobjc-trampolines.dylib",
    "System/Library/CoreServices/SystemVersion.plist",
    "System/Cryptexes/OS/System/Library/Caches/com.apple.dyld/dyld_shared_cache_arm64e",
    "System/Library/PrivateFrameworks/CoreUI.framework/Info.plist",
    "System/Library/PrivateFrameworks/SFSymbols.framework/Info.plist",
    "usr/share/langid/langid.inv",
    "System/Library/PrivateFrameworks/SFSymbols.framework/Localizable.loctable",
    "System/Library/PrivateFrameworks/SFSymbols.framework/metadata/index.plist",
    "System/Library/PrivateFrameworks/SFSymbols.framework/metadata/metadata.store",
    "System/Library/PrivateFrameworks/SFSymbols.framework/_CodeSignature/CodeResources",
    // Standalone SystemCryptex dylib required by real Apple `pkd`
    "System/Library/PrivateFrameworks/PlugInKitDaemon.framework/PlugInKitDaemon",
    "System/Library/PrivateFrameworks/PlugInKitDaemon.framework/Info.plist",
    // UIKitCore metadata, localization, and indexed collation plists (needed by App Library / Contacts / Tables)
    "System/Library/PrivateFrameworks/UIKitCore.framework/Info.plist",
    "System/Library/PrivateFrameworks/UIKitCore.framework/Localizable.loctable",
    "System/Library/PrivateFrameworks/UIKitCore.framework/en.lproj/UITableViewLocalizedSectionIndex.plist",
    "System/Library/PrivateFrameworks/UIKitCore.framework/zh_CN.lproj/UITableViewLocalizedSectionIndex.plist",
    // Real Apple VPM system daemon executables in their canonical iOS paths
    "usr/libexec/containermanagerd",
    "usr/libexec/pkd",
    "usr/libexec/lsd",
    "usr/libexec/runningboardd",
    "System/Library/PrivateFrameworks/DragUI.framework/Support/druid",
    "System/Library/PrivateFrameworks/ChronoCore.framework/Support/chronod",
];

pub const BUILD_LOCKED_RESOURCE_TREES: &[&str] = &[
    "System/Library/PrivateFrameworks/CoreUI.framework/DesignLibrary-iOS.bundle",
    "System/Library/PrivateFrameworks/UIKitCore.framework/Artwork.bundle",
    "System/Library/PrivateFrameworks/UIKitCore.framework/BoundingPathData.bundle",
    "System/Library/PrivateFrameworks/SFSymbols.framework/CoreGlyphs.bundle",
    "System/Library/PrivateFrameworks/SFSymbols.framework/CoreGlyphsPriority.bundle",
    "System/Library/PrivateFrameworks/SFSymbols.framework/CoreGlyphsPrivate.bundle",
    // Shared iOS system framework resources, LaunchDaemons, and VPM daemon bundles
    "System/Library/LaunchDaemons",
    "System/Library/PrivateFrameworks/SpringBoardHome.framework",
    "System/Library/PrivateFrameworks/SpringBoardFoundation.framework",
    "System/Library/PrivateFrameworks/SpringBoardUIServices.framework",
    "System/Library/PrivateFrameworks/DragUI.framework",
    "System/Library/PrivateFrameworks/ChronoCore.framework",
    "System/Library/PrivateFrameworks/PlatterKit.framework",
    "System/Library/PrivateFrameworks/MaterialKit.framework",
    "System/Library/PrivateFrameworks/PlugInKitDaemon.framework",
    "System/Library/PrivateFrameworks/NotesEditor.framework",
    "System/Library/PrivateFrameworks/NotesUI.framework",
    "System/Library/PrivateFrameworks/NotesShared.framework",
    "System/Library/PrivateFrameworks/WeatherCore.framework",
    // Real Apple WidgetKit & Today View system framework resources
    "System/Library/PrivateFrameworks/BatteryCenterUI.framework",
    "System/Library/PrivateFrameworks/BatteryCenter.framework",
    "System/Library/PrivateFrameworks/MobileTimerUI.framework",
    "System/Library/PrivateFrameworks/AppPredictionUIWidget.framework",
    "System/Library/PrivateFrameworks/Weather.framework",
    "System/Library/PrivateFrameworks/CalendarUIKit.framework",
    "System/Library/PrivateFrameworks/CalendarWidget.framework",
    "System/Library/PrivateFrameworks/ChronoServices.framework",
    "System/Library/PrivateFrameworks/ChronoUIServices.framework",
];

/// Core dyld shared cache and standalone loader paths inside an iOS IPSW SystemOS/RamDisk.
pub const CACHE_SEARCH_DIRS: &[&str] = &[
    "System/Cryptexes/OS/System/Library/Caches/com.apple.dyld",
    "System/Library/Caches/com.apple.dyld",
    "System/Library/dyld",
];

fn u32le(b: &[u8], off: usize) -> Result<u32> {
    let s = b.get(off..off + 4).ok_or("truncated u32le")?;
    Ok(u32::from_le_bytes(s.try_into().unwrap()))
}
fn u64le(b: &[u8], off: usize) -> Result<u64> {
    let s = b.get(off..off + 8).ok_or("truncated u64le")?;
    Ok(u64::from_le_bytes(s.try_into().unwrap()))
}
fn u32be(b: &[u8], off: usize) -> Result<u32> {
    let s = b.get(off..off + 4).ok_or("truncated u32be")?;
    Ok(u32::from_be_bytes(s.try_into().unwrap()))
}
fn u64be(b: &[u8], off: usize) -> Result<u64> {
    let s = b.get(off..off + 8).ok_or("truncated u64be")?;
    Ok(u64::from_be_bytes(s.try_into().unwrap()))
}

// ============================================================================
// 1. UDIF DMG Reader (Zero-`hdiutil`, supports Raw + UDIF koly/blkx zlib/zero/raw)
// ============================================================================

#[derive(Clone, Debug)]
struct BlkxChunk {
    entry_type: u32,
    sector_start: u64,
    sector_count: u64,
    comp_offset: u64,
    comp_length: u64,
}

#[derive(Clone, Debug)]
struct BlkxPartition {
    #[allow(dead_code)]
    name: String,
    first_sector: u64,
    sector_count: u64,
    chunks: Vec<BlkxChunk>,
}

/// Hint the OS kernel (Linux / HarmonyOS) to drop page-cache pages for `file`
/// so multi-GB DMG reads and 100k+ extracted RootFS writes do not bloat RSS /
/// cgroup memory during on-device IPSW import.
pub(crate) fn drop_file_page_cache(file: &File) {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::io::AsRawFd;
        extern "C" {
            fn posix_fadvise(fd: i32, offset: i64, len: i64, advice: i32) -> i32;
        }
        const POSIX_FADV_DONTNEED: i32 = 4;
        unsafe {
            let _ = posix_fadvise(file.as_raw_fd(), 0, 0, POSIX_FADV_DONTNEED);
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = file;
    }
}

/// Hint the OS kernel to drop page cache for a file path if readable.
pub(crate) fn drop_path_page_cache(path: &Path) {
    #[cfg(target_os = "linux")]
    {
        if let Ok(f) = File::open(path) {
            drop_file_page_cache(&f);
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = path;
    }
}

enum ImageBacking {
    File(File),
    SubFile(super::aea_decrypt::SubFile),
    Aea(super::aea_decrypt::AeaRandomAccess),
}

impl ImageBacking {
    fn len(&self) -> u64 {
        match self {
            ImageBacking::File(f) => f.metadata().map(|m| m.len()).unwrap_or(0),
            ImageBacking::SubFile(s) => s.len(),
            ImageBacking::Aea(a) => a.len(),
        }
    }

    fn read_exact_at(&mut self, offset: u64, out: &mut [u8]) -> Result<()> {
        match self {
            ImageBacking::File(f) => {
                f.seek(SeekFrom::Start(offset)).map_err(|e| e.to_string())?;
                f.read_exact(out)
                    .map_err(|e| format!("raw image read at {offset:#x}: {e}"))
            }
            ImageBacking::SubFile(s) => {
                s.seek(SeekFrom::Start(offset)).map_err(|e| e.to_string())?;
                s.read_exact(out)
                    .map_err(|e| format!("subfile image read at {offset:#x}: {e}"))
            }
            ImageBacking::Aea(a) => a.read_into(offset, out),
        }
    }

    fn drop_page_cache(&self) {
        match self {
            ImageBacking::File(f) => drop_file_page_cache(f),
            ImageBacking::SubFile(s) => drop_file_page_cache(s.inner_file()),
            ImageBacking::Aea(_) => {}
        }
    }
}

/// Random-access block image over a raw filesystem/GPT image, UDIF `.dmg`,
/// ZIP-Stored `.dmg` subfile, or on-demand decrypted `.dmg.aea` inside `.ipsw`.
pub struct DiskImage {
    backing: ImageBacking,
    file_len: u64,
    data_fork_offset: u64,
    partitions: Vec<BlkxPartition>,
    is_udif: bool,
    // Small direct-mapped 4 KiB page cache for raw APFS B-tree node reads
    raw_page_cache: Vec<(u64, [u8; 4096])>,
    // Byte-bounded LRU cache for inflated UDIF zlib chunks (key = data_fork_offset + comp_offset)
    zlib_chunk_cache: std::collections::VecDeque<(u64, Vec<u8>)>,
    zlib_cache_bytes: usize,
    // Periodic read counter to evict kernel page cache on huge sequential/random DMG scans
    bytes_read_since_advise: u64,
}

const RAW_CACHE_SLOTS: usize = 512; // 2 MiB of hot APFS omap/B-tree blocks
const ZLIB_CACHE_SLOTS: usize = 32;
const ZLIB_CACHE_MAX_BYTES: usize = 16 * 1024 * 1024; // Hard 16 MiB RAM cap for UDIF chunk cache
const ZLIB_CACHE_SINGLE_MAX_BYTES: usize = 8 * 1024 * 1024;
const DMG_FADVISE_INTERVAL_BYTES: u64 = 64 * 1024 * 1024; // Drop DMG page cache every 64 MiB read

impl DiskImage {
    fn from_backing(mut backing: ImageBacking) -> Result<Self> {
        let file_len = backing.len();
        if file_len >= 512 {
            let mut koly = [0u8; 512];
            backing.read_exact_at(file_len - 512, &mut koly)?;
            if &koly[0..4] == b"koly" {
                let data_fork_offset = u64be(&koly, 24)?;
                let xml_offset = u64be(&koly, 216)?;
                let xml_length = u64be(&koly, 224)?;
                if xml_length == 0 || xml_offset + xml_length > file_len {
                    return Err("invalid UDIF koly XML plist bounds".into());
                }
                let mut xml_bytes = vec![0u8; xml_length as usize];
                backing.read_exact_at(xml_offset, &mut xml_bytes)?;
                let partitions = parse_udif_blkx(&xml_bytes)?;
                return Ok(Self {
                    backing,
                    file_len,
                    data_fork_offset,
                    partitions,
                    is_udif: true,
                    raw_page_cache: Vec::new(),
                    zlib_chunk_cache: std::collections::VecDeque::with_capacity(ZLIB_CACHE_SLOTS),
                    zlib_cache_bytes: 0,
                    bytes_read_since_advise: 0,
                });
            }
        }
        Ok(Self {
            backing,
            file_len,
            data_fork_offset: 0,
            partitions: Vec::new(),
            is_udif: false,
            raw_page_cache: vec![(u64::MAX, [0u8; 4096]); RAW_CACHE_SLOTS],
            zlib_chunk_cache: std::collections::VecDeque::new(),
            zlib_cache_bytes: 0,
            bytes_read_since_advise: 0,
        })
    }

    pub fn open(path: &Path) -> Result<Self> {
        let file = File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
        Self::from_backing(ImageBacking::File(file))
    }

    pub fn open_subfile(path: &Path, data_start: u64, len: u64) -> Result<Self> {
        let file = File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
        let sub = super::aea_decrypt::SubFile::new(file, data_start, len)?;
        Self::from_backing(ImageBacking::SubFile(sub))
    }

    pub fn open_ipsw_stored_aea(
        ipsw_path: &Path,
        data_start: u64,
        len: u64,
        fcs_cache: &Path,
    ) -> Result<Self> {
        let file = File::open(ipsw_path)
            .map_err(|e| format!("open IPSW {}: {e}", ipsw_path.display()))?;
        let aea = super::aea_decrypt::AeaRandomAccess::open_subfile(
            file,
            data_start,
            len,
            fcs_cache,
        )?;
        Self::from_backing(ImageBacking::Aea(aea))
    }

    pub fn is_udif(&self) -> bool {
        self.is_udif
    }

    pub fn logical_size(&self) -> u64 {
        if !self.is_udif {
            return self.file_len;
        }
        self.partitions
            .iter()
            .map(|p| (p.first_sector + p.sector_count) * 512)
            .max()
            .unwrap_or(0)
    }

    fn note_disk_read(&mut self, n: usize) {
        self.bytes_read_since_advise = self.bytes_read_since_advise.saturating_add(n as u64);
        if self.bytes_read_since_advise >= DMG_FADVISE_INTERVAL_BYTES {
            self.bytes_read_since_advise = 0;
            self.backing.drop_page_cache();
        }
    }

    pub fn read_at(&mut self, offset: u64, len: usize) -> Result<Vec<u8>> {
        let mut out = vec![0u8; len];
        self.read_into(offset, &mut out)?;
        Ok(out)
    }

    /// Zero-allocation read directly into caller's buffer (avoids millions of
    /// 4 KiB `Vec<u8>` allocations during 100k+ file APFS tree walks).
    pub fn read_into(&mut self, offset: u64, out: &mut [u8]) -> Result<()> {
        let len = out.len();
        if len == 0 {
            return Ok(());
        }
        if !self.is_udif {
            // Fast path for single 4 KiB APFS B-tree / omap block reads
            if len == 4096 && (offset & 0xfff) == 0 && !self.raw_page_cache.is_empty() {
                let page_no = offset >> 12;
                let slot = (page_no as usize) & (RAW_CACHE_SLOTS - 1);
                if self.raw_page_cache[slot].0 == page_no {
                    out.copy_from_slice(&self.raw_page_cache[slot].1);
                    return Ok(());
                }
                self.backing
                    .read_exact_at(offset, &mut self.raw_page_cache[slot].1)?;
                self.raw_page_cache[slot].0 = page_no;
                out.copy_from_slice(&self.raw_page_cache[slot].1);
                self.note_disk_read(4096);
                return Ok(());
            }
            self.backing.read_exact_at(offset, out)?;
            self.note_disk_read(len);
            return Ok(());
        }

        out.fill(0);
        let mut remaining = len;
        let mut dst_pos = 0usize;
        let mut cur_off = offset;

        while remaining > 0 {
            let sector = cur_off / 512;
            let in_sector = (cur_off % 512) as usize;

            let Some(part) = self
                .partitions
                .iter()
                .find(|p| sector >= p.first_sector && sector < p.first_sector + p.sector_count)
            else {
                // Unmapped gap -> zero fill one sector step
                let step = remaining.min(512 - in_sector);
                cur_off += step as u64;
                dst_pos += step;
                remaining -= step;
                continue;
            };

            let rel_sector = sector - part.first_sector;
            let idx = part
                .chunks
                .partition_point(|c| c.sector_start + c.sector_count <= rel_sector);
            let Some(chunk) = part.chunks.get(idx).filter(|c| {
                rel_sector >= c.sector_start && rel_sector < c.sector_start + c.sector_count
            }) else {
                let step = remaining.min(512 - in_sector);
                cur_off += step as u64;
                dst_pos += step;
                remaining -= step;
                continue;
            };

            let chunk_byte_offset = ((rel_sector - chunk.sector_start) * 512) as usize + in_sector;
            let chunk_total_bytes = (chunk.sector_count * 512) as usize;
            let avail = chunk_total_bytes.saturating_sub(chunk_byte_offset);
            let step = remaining.min(avail);

            match chunk.entry_type {
                // Zero-fill / comment / ignore
                0x0000_0000 | 0x0000_0002 | 0x7fff_fffe | 0xffff_ffff => {
                    // `out` is already zero-initialized
                }
                // Raw uncompressed copy
                0x0000_0001 => {
                    let foff =
                        self.data_fork_offset + chunk.comp_offset + chunk_byte_offset as u64;
                    self.backing
                        .read_exact_at(foff, &mut out[dst_pos..dst_pos + step])
                        .map_err(|e| format!("UDIF raw chunk read: {e}"))?;
                    self.note_disk_read(step);
                }
                // Zlib compressed chunk (byte-bounded LRU cache <= 16 MiB)
                0x8000_0005 => {
                    let foff = self.data_fork_offset + chunk.comp_offset;
                    let cached_pos = self.zlib_chunk_cache.iter().position(|(k, _)| *k == foff);
                    if let Some(pos) = cached_pos {
                        if pos != 0 {
                            if let Some(item) = self.zlib_chunk_cache.remove(pos) {
                                self.zlib_chunk_cache.push_front(item);
                            }
                        }
                        let decompressed = &self.zlib_chunk_cache[0].1;
                        if chunk_byte_offset + step > decompressed.len() {
                            return Err("UDIF zlib chunk shorter than sector count".into());
                        }
                        out[dst_pos..dst_pos + step].copy_from_slice(
                            &decompressed[chunk_byte_offset..chunk_byte_offset + step],
                        );
                    } else {
                        let comp_len = chunk.comp_length as usize;
                        let mut compressed = vec![0u8; comp_len];
                        self.backing
                            .read_exact_at(foff, &mut compressed)
                            .map_err(|e| format!("UDIF zlib chunk read: {e}"))?;
                        self.note_disk_read(comp_len);
                        let mut decoder = ZlibDecoder::new(&compressed[..]);
                        let mut buf = Vec::with_capacity(chunk_total_bytes);
                        decoder
                            .read_to_end(&mut buf)
                            .map_err(|e| format!("UDIF zlib inflate: {e}"))?;
                        drop(compressed);
                        if chunk_byte_offset + step > buf.len() {
                            return Err("UDIF zlib chunk shorter than sector count".into());
                        }
                        out[dst_pos..dst_pos + step]
                            .copy_from_slice(&buf[chunk_byte_offset..chunk_byte_offset + step]);
                        let buf_len = buf.len();
                        if buf_len <= ZLIB_CACHE_SINGLE_MAX_BYTES {
                            while self.zlib_chunk_cache.len() >= ZLIB_CACHE_SLOTS
                                || (self.zlib_cache_bytes.saturating_add(buf_len)
                                    > ZLIB_CACHE_MAX_BYTES
                                    && !self.zlib_chunk_cache.is_empty())
                            {
                                if let Some((_, evicted)) = self.zlib_chunk_cache.pop_back() {
                                    self.zlib_cache_bytes =
                                        self.zlib_cache_bytes.saturating_sub(evicted.len());
                                }
                            }
                            self.zlib_cache_bytes = self.zlib_cache_bytes.saturating_add(buf_len);
                            self.zlib_chunk_cache.push_front((foff, buf));
                        }
                    }
                }
                other => {
                    return Err(format!(
                        "unsupported UDIF blkx compression type {other:#x} (raw/zero/zlib supported natively)"
                    ));
                }
            }

            cur_off += step as u64;
            dst_pos += step;
            remaining -= step;
        }
        Ok(())
    }
}

fn parse_udif_blkx(xml_bytes: &[u8]) -> Result<Vec<BlkxPartition>> {
    let val = plist::Value::from_reader(std::io::Cursor::new(xml_bytes))
        .map_err(|e| format!("parse UDIF plist: {e}"))?;
    let blkx = val
        .as_dictionary()
        .and_then(|d| d.get("resource-fork"))
        .and_then(plist::Value::as_dictionary)
        .and_then(|d| d.get("blkx"))
        .and_then(plist::Value::as_array)
        .ok_or("UDIF plist missing resource-fork/blkx array")?;

    let mut partitions = Vec::new();
    for entry in blkx {
        let Some(dict) = entry.as_dictionary() else {
            continue;
        };
        let name = dict
            .get("Name")
            .and_then(plist::Value::as_string)
            .unwrap_or("")
            .to_string();
        let Some(data) = dict.get("Data").and_then(plist::Value::as_data) else {
            continue;
        };
        if data.len() < 204 || &data[0..4] != b"mish" {
            continue;
        }
        let first_sector = u64be(data, 8)?;
        let sector_count = u64be(data, 16)?;
        let chunk_count = u32be(data, 200)? as usize;
        let mut chunks = Vec::with_capacity(chunk_count);
        for i in 0..chunk_count {
            let off = 204 + i * 40;
            if off + 40 > data.len() {
                break;
            }
            let entry_type = u32be(data, off)?;
            let sector_start = u64be(data, off + 8)?;
            let c_sector_count = u64be(data, off + 16)?;
            let comp_offset = u64be(data, off + 24)?;
            let comp_length = u64be(data, off + 32)?;
            if entry_type == 0xffff_ffff {
                break;
            }
            chunks.push(BlkxChunk {
                entry_type,
                sector_start,
                sector_count: c_sector_count,
                comp_offset,
                comp_length,
            });
        }
        partitions.push(BlkxPartition {
            name,
            first_sector,
            sector_count,
            chunks,
        });
    }
    Ok(partitions)
}

// ============================================================================
// 2. Read-Only APFS Container & Volume Reader (Zero `hdiutil`/`mount`)
//    Backed by our vendored `apfs` crate with Sealed Volume (BTNODE_NOHEADER +
//    root-relative child OID + physical FEXT tree) and `decmpfs` support.
// ============================================================================

/// Apple APFS GPT partition type GUID in mixed-endian GPT layout:
/// `7C3457EF-0000-11AA-AA11-00306543ECAC`
const APFS_GPT_GUID: [u8; 16] = [
    0xef, 0x57, 0x34, 0x7c, 0x00, 0x00, 0xaa, 0x11, 0xaa, 0x11, 0x00, 0x30, 0x65, 0x43, 0xec, 0xac,
];

/// Bounded 16 MiB (4,096 × 4 KiB) second-chance (clock) block cache inside
/// `ContainerSlice` dedicated to exact 4 KiB aligned APFS metadata/B-tree reads.
/// Keeps APFS OMAP + Catalog + Fext internal B-tree nodes permanently hot in RAM
/// without polluting or evicting bulk file-data segments in `AeaRandomAccess`.
const APFS_BLOCK_CACHE_SLOTS: usize = 4096;

struct ApfsBlockSlot {
    offset: u64,
    data: Box<[u8; 4096]>,
    referenced: bool,
}

struct ApfsBlockCache {
    index: std::collections::HashMap<u64, usize>,
    slots: Vec<ApfsBlockSlot>,
    hand: usize,
}

impl ApfsBlockCache {
    fn new() -> Self {
        Self {
            index: std::collections::HashMap::with_capacity(APFS_BLOCK_CACHE_SLOTS),
            slots: Vec::new(),
            hand: 0,
        }
    }

    fn get(&mut self, offset: u64, out: &mut [u8]) -> bool {
        if let Some(&slot_idx) = self.index.get(&offset) {
            let slot = &mut self.slots[slot_idx];
            slot.referenced = true;
            out.copy_from_slice(&slot.data[..]);
            true
        } else {
            false
        }
    }

    fn insert(&mut self, offset: u64, data: &[u8]) {
        if data.len() != 4096 {
            return;
        }
        if let Some(&slot_idx) = self.index.get(&offset) {
            self.slots[slot_idx].referenced = true;
            return;
        }
        if self.slots.len() < APFS_BLOCK_CACHE_SLOTS {
            let mut boxed = Box::new([0u8; 4096]);
            boxed.copy_from_slice(data);
            let slot_idx = self.slots.len();
            self.slots.push(ApfsBlockSlot {
                offset,
                data: boxed,
                referenced: true,
            });
            self.index.insert(offset, slot_idx);
            return;
        }
        loop {
            let slot_idx = self.hand;
            self.hand = (self.hand + 1) % APFS_BLOCK_CACHE_SLOTS;
            if self.slots[slot_idx].referenced {
                self.slots[slot_idx].referenced = false;
            } else {
                let old_off = self.slots[slot_idx].offset;
                self.index.remove(&old_off);
                self.slots[slot_idx].offset = offset;
                self.slots[slot_idx].data.copy_from_slice(data);
                self.slots[slot_idx].referenced = true;
                self.index.insert(offset, slot_idx);
                return;
            }
        }
    }
}

/// `Read + Seek` adapter exposing an APFS container slice inside a `DiskImage`
/// (raw partition, GPT disk image, or UDIF compressed `.dmg`) at `base_offset`.
struct ContainerSlice {
    image: std::sync::Arc<std::sync::Mutex<DiskImage>>,
    base_offset: u64,
    len: u64,
    pos: u64,
    block_cache: ApfsBlockCache,
}

impl ContainerSlice {
    fn new(image: std::sync::Arc<std::sync::Mutex<DiskImage>>, base_offset: u64, logical_size: u64) -> Self {
        let len = logical_size.saturating_sub(base_offset);
        Self {
            image,
            base_offset,
            len,
            pos: 0,
            block_cache: ApfsBlockCache::new(),
        }
    }
}

impl Read for ContainerSlice {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.pos >= self.len || buf.is_empty() {
            return Ok(0);
        }
        let avail = (self.len - self.pos).min(buf.len() as u64) as usize;
        let is_4k_block = avail == 4096 && (self.pos & 4095) == 0;
        if is_4k_block && self.block_cache.get(self.pos, &mut buf[..4096]) {
            self.pos += 4096;
            return Ok(4096);
        }
        let mut guard = self
            .image
            .lock()
            .map_err(|_| std::io::Error::other("DiskImage mutex poisoned"))?;
        guard
            .read_into(self.base_offset + self.pos, &mut buf[..avail])
            .map_err(std::io::Error::other)?;
        drop(guard);
        if is_4k_block {
            self.block_cache.insert(self.pos, &buf[..4096]);
        }
        self.pos += avail as u64;
        Ok(avail)
    }
}

impl Seek for ContainerSlice {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        let next = match pos {
            SeekFrom::Start(o) => o as i128,
            SeekFrom::Current(o) => self.pos as i128 + o as i128,
            SeekFrom::End(o) => self.len as i128 + o as i128,
        };
        if next < 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "seek before start of APFS container",
            ));
        }
        self.pos = next as u64;
        Ok(self.pos)
    }
}

pub(crate) const HM_VIRTUAL_SYMLINK_MAGIC: &[u8; 12] = b"\x7fHMSYMLINK1\n";

/// Reads a HarmonyOS virtual symlink file (`\x7fHMSYMLINK1\n<target>`) if `path` is one.
pub(crate) fn read_virtual_symlink(path: &Path) -> Option<String> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.len() <= HM_VIRTUAL_SYMLINK_MAGIC.len() as u64 || meta.len() > 4096 {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    let rest = bytes.strip_prefix(HM_VIRTUAL_SYMLINK_MAGIC)?;
    let target = std::str::from_utf8(rest).ok()?.trim_end_matches('\0');
    if target.is_empty() {
        return None;
    }
    Some(target.to_string())
}

/// Resolves `candidate` through up to 8 virtual symlink hops anchored at `ios_root`,
/// returning `Some(path)` only if the final target is a regular (non-virtual-symlink) file.
pub(crate) fn resolve_virtual_file(ios_root: &Path, candidate: &Path) -> Option<std::path::PathBuf> {
    let mut cur = candidate.to_path_buf();
    for _ in 0..8 {
        if let Some(target) = read_virtual_symlink(&cur) {
            cur = if let Some(abs_rel) = target.strip_prefix('/') {
                ios_root.join(abs_rel)
            } else {
                cur.parent()?.join(target)
            };
            continue;
        }
        return cur.is_file().then_some(cur);
    }
    None
}

/// Resolves parent directory components of `rel` inside `ios_root` across any POSIX
/// or `\x7fHMSYMLINK1\n` virtual symlinks so `create_dir_all(parent)` never hits `ENOTDIR`.
/// Returns `None` if an intermediate parent is a non-symlink regular file.
pub(crate) fn resolve_virtual_dest(ios_root: &Path, rel: &str) -> Option<std::path::PathBuf> {
    let parts: Vec<&str> = rel
        .trim_start_matches('/')
        .split('/')
        .filter(|s| !s.is_empty() && *s != ".")
        .collect();
    if parts.is_empty() {
        return None;
    }
    let mut cur = ios_root.to_path_buf();
    for (idx, comp) in parts.iter().enumerate() {
        if *comp == ".." {
            return None;
        }
        cur.push(comp);
        if idx + 1 == parts.len() {
            break;
        }
        for _ in 0..8 {
            if let Some(target) = read_virtual_symlink(&cur) {
                cur = if let Some(abs_rel) = target.strip_prefix('/') {
                    ios_root.join(abs_rel.trim_start_matches('/'))
                } else {
                    cur.parent()?.join(target)
                };
                continue;
            }
            if let Ok(meta) = std::fs::symlink_metadata(&cur) {
                if meta.file_type().is_symlink() {
                    if let Ok(target) = std::fs::read_link(&cur) {
                        let tstr = target.to_string_lossy();
                        cur = if let Some(abs_rel) = tstr.strip_prefix('/') {
                            ios_root.join(abs_rel.trim_start_matches('/'))
                        } else {
                            cur.parent()?.join(target)
                        };
                        continue;
                    }
                }
                if !meta.is_dir() {
                    return None;
                }
            }
            break;
        }
    }
    Some(cur)
}

/// Creates a POSIX symlink at `dest`, or falls back to Harmonios's virtual symlink file
/// (`\x7fHMSYMLINK1\n<target>`) when the HarmonyOS app sandbox rejects `symlink()` (`EPERM`/`EACCES`).
pub(crate) fn write_symlink_or_virtual(
    target: &str,
    dest: &Path,
    symlinks_supported: &mut bool,
) -> Result<()> {
    #[cfg(unix)]
    if *symlinks_supported {
        match std::os::unix::fs::symlink(target, dest) {
            Ok(()) => return Ok(()),
            Err(e)
                if e.kind() == std::io::ErrorKind::PermissionDenied
                    || matches!(e.raw_os_error(), Some(1 | 13)) =>
            {
                *symlinks_supported = false;
            }
            Err(_) => {}
        }
    }
    let mut payload = Vec::with_capacity(HM_VIRTUAL_SYMLINK_MAGIC.len() + target.len());
    payload.extend_from_slice(HM_VIRTUAL_SYMLINK_MAGIC);
    payload.extend_from_slice(target.as_bytes());
    std::fs::write(dest, payload)
        .map_err(|e| format!("virtual symlink {} -> {target}: {e}", dest.display()))
}

/// Normalize a symlink target against `guest_rel` inside our flattened `ios-root`
/// (where `System/Cryptexes/OS/<X>` is merged directly at `<X>`).
/// Returns:
/// - `None` if this symlink is a Cryptex self-mount (`<X> -> /System/Cryptexes/OS/<X>`),
///   which would either fail with `EISDIR` over the Pass-1 directory or clobber a Pass-1 file.
/// - `Some(rewritten_target)` otherwise (rewriting `/System/Cryptexes/OS/<Y>` -> `/<Y>`).
pub(crate) fn normalize_cryptex_symlink_target(guest_rel: &str, target: &str) -> Option<String> {
    let rel_clean = guest_rel.trim_start_matches('/');
    let mut parts: Vec<&str> = Vec::new();
    if target.starts_with('/') {
        for seg in target.split('/') {
            match seg {
                "" | "." => {}
                ".." => {
                    parts.pop();
                }
                s => parts.push(s),
            }
        }
    } else {
        if let Some((parent, _)) = rel_clean.rsplit_once('/') {
            for seg in parent.split('/') {
                if !seg.is_empty() && seg != "." {
                    parts.push(seg);
                }
            }
        }
        for seg in target.split('/') {
            match seg {
                "" | "." => {}
                ".." => {
                    parts.pop();
                }
                s => parts.push(s),
            }
        }
    }
    let resolved = parts.join("/");
    if let Some(cryptex_inner) = resolved.strip_prefix("System/Cryptexes/OS/") {
        if cryptex_inner == rel_clean {
            return None;
        }
        return Some(format!("/{cryptex_inner}"));
    }
    if resolved == "System/Cryptexes/OS" {
        return None;
    }
    Some(target.to_string())
}

/// Payload emitted by [`ApfsReader::extract_volume_streaming`] for each
/// non-locally-staged file: inline slice for files <= 4 MiB, or temporary
/// spill file on disk for rare large files (> 4 MiB).
pub enum StreamedPayload<'a> {
    Bytes(&'a [u8]),
    SpillFile(&'a Path, u64),
    Symlink(&'a str),
    EmptyDir,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct FullExtractStats {
    pub files: usize,
    pub symlinks: usize,
    pub skipped_entries: usize,
    pub bytes: u64,
}

#[derive(Clone, Debug)]
pub struct ApfsVolumeInfo {
    pub index: usize,
    pub name: String,
}

#[derive(Clone, Debug)]
pub struct ApfsDirEntry {
    pub name: String,
    pub inode: u64,
    pub is_dir: bool,
    pub is_symlink: bool,
}

pub struct ApfsReader {
    volumes: Vec<apfs::ApfsVolume<ContainerSlice>>,
    volume_infos: Vec<ApfsVolumeInfo>,
}

fn to_abs_apfs_path(rel_path: &str) -> String {
    let trimmed = rel_path.trim_start_matches('/');
    if trimmed.is_empty() {
        "/".to_string()
    } else {
        format!("/{trimmed}")
    }
}

impl ApfsReader {
    fn from_disk_image(mut image: DiskImage, label: &str) -> Result<Self> {
        let container_offset = find_apfs_container_offset(&mut image)?;
        let logical_size = image.logical_size();
        let shared = std::sync::Arc::new(std::sync::Mutex::new(image));

        let mut volumes = Vec::new();
        let mut volume_infos = Vec::new();
        for vol_idx in 0..100usize {
            let slice = ContainerSlice::new(std::sync::Arc::clone(&shared), container_offset, logical_size);
            match apfs::ApfsVolume::open_volume(slice, vol_idx) {
                Ok(vol) => {
                    volume_infos.push(ApfsVolumeInfo {
                        index: vol_idx,
                        name: vol.volume_info().name.clone(),
                    });
                    volumes.push(vol);
                }
                Err(apfs::ApfsError::NoVolume) => break,
                Err(e) if vol_idx == 0 => {
                    return Err(format!("open APFS volume 0 in {label}: {e}"));
                }
                Err(_) => break,
            }
        }

        if volumes.is_empty() {
            return Err("APFS container has no readable volumes".into());
        }
        Ok(Self {
            volumes,
            volume_infos,
        })
    }

    /// Open an APFS container inside a raw partition, GPT disk image, or UDIF `.dmg`.
    pub fn open(path: &Path) -> Result<Self> {
        let image = DiskImage::open(path)?;
        Self::from_disk_image(image, &path.display().to_string())
    }

    /// Open an APFS container directly from a `.dmg.aea` or `.dmg` member inside
    /// a local `.ipsw` ZIP file with zero 5–6 GB temporary DMG written to disk
    /// (on-demand random-access AEA segment decryption with 24 MiB LRU cache).
    /// Falls back to decrypting/extracting into `fallback_work_dir` only if the
    /// IPSW member is ZIP-deflated instead of Stored.
    pub fn open_ipsw_member<F>(
        ipsw_path: &Path,
        member: &str,
        fcs_cache: &Path,
        fallback_work_dir: &Path,
        on_fallback_progress: F,
    ) -> Result<(Self, Option<PathBuf>)>
    where
        F: FnMut(u64, u64),
    {
        let stored_span = {
            let file = File::open(ipsw_path)
                .map_err(|e| format!("open IPSW {}: {e}", ipsw_path.display()))?;
            let mut zip = zip::ZipArchive::new(file).map_err(|e| format!("invalid IPSW zip: {e}"))?;
            let entry = zip
                .by_name(member)
                .map_err(|e| format!("member '{member}' missing in IPSW: {e}"))?;
            if entry.compression() == zip::CompressionMethod::Stored {
                Some((entry.data_start(), entry.size()))
            } else {
                None
            }
        };

        if let Some((data_start, total_size)) = stored_span {
            let image = if member.ends_with(".aea") {
                DiskImage::open_ipsw_stored_aea(ipsw_path, data_start, total_size, fcs_cache)?
            } else {
                DiskImage::open_subfile(ipsw_path, data_start, total_size)?
            };
            let reader = Self::from_disk_image(image, member)?;
            return Ok((reader, None));
        }

        // Deflated member fallback (rare for iOS IPSW DMGs): materialize to temp file
        let leaf = Path::new(member)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("payload.dmg.aea");
        let tmp_dmg = fallback_work_dir.join(leaf.trim_end_matches(".aea"));
        super::aea_decrypt::decrypt_aea_from_ipsw_member(
            ipsw_path,
            member,
            &tmp_dmg,
            fcs_cache,
            on_fallback_progress,
        )?;
        drop_path_page_cache(&tmp_dmg);
        let reader = Self::open(&tmp_dmg)?;
        Ok((reader, Some(tmp_dmg)))
    }

    pub fn volumes(&self) -> &[ApfsVolumeInfo] {
        &self.volume_infos
    }

    /// List directory entries at `rel_path` in `vol_idx`. Returns `Ok(None)` if not found.
    pub fn list_dir(&mut self, vol_idx: usize, rel_path: &str) -> Result<Option<Vec<ApfsDirEntry>>> {
        let vol = self
            .volumes
            .get_mut(vol_idx)
            .ok_or("APFS volume index out of range")?;
        let abs = to_abs_apfs_path(rel_path);
        match vol.list_directory(&abs) {
            Ok(entries) => Ok(Some(
                entries
                    .into_iter()
                    .map(|e| ApfsDirEntry {
                        name: e.name,
                        inode: e.oid,
                        is_dir: e.kind == apfs::EntryKind::Directory,
                        is_symlink: e.kind == apfs::EntryKind::Symlink,
                    })
                    .collect(),
            )),
            Err(apfs::ApfsError::FileNotFound(_)) | Err(apfs::ApfsError::NotADirectory(_)) => {
                Ok(None)
            }
            Err(e) => Err(format!("APFS list_dir '{rel_path}': {e}")),
        }
    }

    /// Read the full contents of a regular file at `rel_path` in `vol_idx`.
    pub fn read_file(&mut self, vol_idx: usize, rel_path: &str) -> Result<Option<Vec<u8>>> {
        let vol = self
            .volumes
            .get_mut(vol_idx)
            .ok_or("APFS volume index out of range")?;
        let abs = to_abs_apfs_path(rel_path);
        match vol.read_file(&abs) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(apfs::ApfsError::FileNotFound(_)) | Err(apfs::ApfsError::NotADirectory(_)) => {
                Ok(None)
            }
            Err(e) => Err(format!("APFS read_file '{rel_path}': {e}")),
        }
    }

    /// Stream a regular file at `rel_path` in `vol_idx` directly to `dest` on disk
    /// (constant memory even for 1+ GB `dyld_shared_cache` subcaches).
    pub fn extract_file_to_path(
        &mut self,
        vol_idx: usize,
        rel_path: &str,
        dest: &Path,
    ) -> Result<bool> {
        let vol = self
            .volumes
            .get_mut(vol_idx)
            .ok_or("APFS volume index out of range")?;
        let abs = to_abs_apfs_path(rel_path);
        // Check APFS existence/kind BEFORE creating host parent directories so missing
        // paths under virtual symlink ancestors never trigger ENOTDIR.
        let stat = match vol.stat(&abs) {
            Ok(s) => s,
            Err(apfs::ApfsError::FileNotFound(_)) | Err(apfs::ApfsError::NotADirectory(_)) => {
                return Ok(false);
            }
            Err(e) => return Err(format!("APFS stat '{rel_path}': {e}")),
        };
        if stat.kind == apfs::EntryKind::Directory {
            return Ok(false);
        }
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
        }
        if stat.kind == apfs::EntryKind::Symlink {
            if let Ok(Some(target)) = vol.read_symlink_by_inode(stat.oid) {
                if !target.is_empty() {
                    let mut symlinks_supported = true;
                    write_symlink_or_virtual(&target, dest, &mut symlinks_supported)?;
                    return Ok(true);
                }
            }
            return Ok(false);
        }
        let mut out = std::io::BufWriter::new(
            File::create(dest).map_err(|e| format!("create {}: {e}", dest.display()))?,
        );
        match vol.read_file_to(&abs, &mut out) {
            Ok(written) => {
                let _ = std::io::Write::flush(&mut out);
                if written >= 256 * 1024 {
                    drop_file_page_cache(out.get_ref());
                }
                Ok(true)
            }
            Err(apfs::ApfsError::FileNotFound(_)) | Err(apfs::ApfsError::NotADirectory(_)) => {
                drop(out);
                let _ = std::fs::remove_file(dest);
                Ok(false)
            }
            Err(e) => {
                drop(out);
                let _ = std::fs::remove_file(dest);
                Err(format!("APFS extract '{rel_path}': {e}"))
            }
        }
    }

    /// Recursively extract a directory tree from APFS into `dest_dir`.
    pub fn extract_tree(&mut self, vol_idx: usize, rel_root: &str, dest_dir: &Path) -> Result<usize> {
        self.extract_tree_filtered(vol_idx, rel_root, dest_dir, &[])
    }

    /// Recursively extract a directory tree from APFS into `dest_dir`, skipping any
    /// subdirectories whose name matches `skip_dirs` (e.g. `PlugIns`, `_CodeSignature`).
    pub fn extract_tree_filtered(
        &mut self,
        vol_idx: usize,
        rel_root: &str,
        dest_dir: &Path,
        skip_dirs: &[&str],
    ) -> Result<usize> {
        let Some(root_entries) = self.list_dir(vol_idx, rel_root)? else {
            return Ok(0);
        };
        let mut count = 0usize;
        let mut stack = vec![(rel_root.to_string(), dest_dir.to_path_buf(), root_entries)];
        while let Some((cur_rel, cur_dest, entries)) = stack.pop() {
            std::fs::create_dir_all(&cur_dest).map_err(|e| e.to_string())?;
            for entry in entries {
                if entry.name == "." || entry.name == ".." || entry.is_symlink {
                    continue;
                }
                if entry.is_dir && skip_dirs.iter().any(|s| *s == entry.name) {
                    continue;
                }
                let child_rel = format!("{cur_rel}/{}", entry.name);
                let child_dest = cur_dest.join(&entry.name);
                if entry.is_dir {
                    if let Some(sub) = self.list_dir(vol_idx, &child_rel)? {
                        stack.push((child_rel, child_dest, sub));
                    }
                } else if self.extract_file_to_path(vol_idx, &child_rel, &child_dest)? {
                    count += 1;
                }
            }
        }
        Ok(count)
    }

    /// Extract an entire APFS volume into `dest_root` using fast inode-based DFS,
    /// skipping any entry for which `should_skip(guest_rel, entry_name, is_dir)` returns `true`.
    /// Entries inside `System/Cryptexes/OS/...` are automatically flattened into `dest_root/...`.
    pub fn extract_volume_filtered<F, P>(
        &mut self,
        vol_idx: usize,
        dest_root: &Path,
        overwrite: bool,
        should_skip: F,
        on_progress: P,
    ) -> Result<FullExtractStats>
    where
        F: FnMut(&str, &str, bool) -> bool,
        P: FnMut(&FullExtractStats),
    {
        self.extract_volume_filtered_with_limits(
            vol_idx,
            dest_root,
            overwrite,
            should_skip,
            |_, _| None,
            on_progress,
        )
    }

    /// Variant of [`Self::extract_volume_filtered`] that enforces per-file logical size limits
    /// before reading APFS extents or decompressing payload data.
    pub fn extract_volume_filtered_with_limits<F, L, P>(
        &mut self,
        vol_idx: usize,
        dest_root: &Path,
        overwrite: bool,
        mut should_skip: F,
        mut max_bytes_for: L,
        mut on_progress: P,
    ) -> Result<FullExtractStats>
    where
        F: FnMut(&str, &str, bool) -> bool,
        L: FnMut(&str, &str) -> Option<u64>,
        P: FnMut(&FullExtractStats),
    {
        let mut stats = FullExtractStats::default();
        let root_oid = {
            let vol = self
                .volumes
                .get_mut(vol_idx)
                .ok_or("APFS volume index out of range")?;
            vol.root_inode()
        };
        let mut stack = vec![(root_oid, String::new())];
        let mut symlinks_supported = true;
        while let Some((dir_oid, cur_rel)) = stack.pop() {
            super::check_cancelled()?;
            let entries = {
                let vol = self
                    .volumes
                    .get_mut(vol_idx)
                    .ok_or("APFS volume index out of range")?;
                match vol.list_directory_raw_by_inode(dir_oid) {
                    Ok(v) => v,
                    Err(apfs::ApfsError::FileNotFound(_))
                    | Err(apfs::ApfsError::NotADirectory(_)) => continue,
                    Err(e) => return Err(format!("APFS list_dir oid={dir_oid}: {e}")),
                }
            };
            for entry in entries {
                if (stats.files + stats.symlinks + stats.skipped_entries).is_multiple_of(64) {
                    super::check_cancelled()?;
                }
                if entry.name == "."
                    || entry.name == ".."
                    || entry.name.is_empty()
                    || entry.name.contains('/')
                    || entry.name.contains("..")
                {
                    continue;
                }
                let raw_rel = if cur_rel.is_empty() {
                    entry.name.clone()
                } else {
                    format!("{cur_rel}/{}", entry.name)
                };
                if entry.kind == apfs::EntryKind::Directory && raw_rel == "System/Cryptexes/OS" {
                    stack.push((entry.oid, String::new()));
                    continue;
                }
                if entry.kind == apfs::EntryKind::Directory
                    && (raw_rel == "private/var/staged_system_apps"
                        || raw_rel == "var/staged_system_apps")
                {
                    // Stage all removable system apps (`AppStore.app`, `Calculator.app`,
                    // `Weather.app`, `Photos.app`, `EmojiPoster.app`, etc.) directly into
                    // `/Applications` so streaming shards match `stage_system_apps()`.
                    stack.push((entry.oid, "Applications".to_string()));
                    continue;
                }
                let guest_rel = raw_rel
                    .strip_prefix("System/Cryptexes/OS/")
                    .unwrap_or(&raw_rel);
                let is_dir = entry.kind == apfs::EntryKind::Directory;
                if should_skip(guest_rel, &entry.name, is_dir) {
                    stats.skipped_entries += 1;
                    continue;
                }
                let dest = dest_root.join(guest_rel);
                match entry.kind {
                    apfs::EntryKind::Directory => {
                        if std::fs::symlink_metadata(&dest).is_ok_and(|m| !m.is_dir()) {
                            if !overwrite {
                                continue;
                            }
                            let _ = std::fs::remove_file(&dest);
                        }
                        std::fs::create_dir_all(&dest)
                            .map_err(|e| format!("mkdir {}: {e}", dest.display()))?;
                        stack.push((entry.oid, raw_rel));
                    }
                    apfs::EntryKind::Symlink => {
                        let target_opt = {
                            let vol = self
                                .volumes
                                .get_mut(vol_idx)
                                .ok_or("APFS volume index out of range")?;
                            match vol.read_symlink_by_inode(entry.oid) {
                                Ok(t) => t,
                                Err(apfs::ApfsError::FileNotFound(_))
                                | Err(apfs::ApfsError::NotADirectory(_)) => None,
                                Err(e) => {
                                    return Err(format!("APFS symlink '{guest_rel}': {e}"))
                                }
                            }
                        };
                        if let Some(target) = target_opt.filter(|t| !t.is_empty()) {
                            let existing_meta = std::fs::symlink_metadata(&dest);
                            let existing = existing_meta.is_ok();
                            if overwrite || !existing {
                                if existing {
                                    if existing_meta.is_ok_and(|m| m.is_dir()) {
                                        continue;
                                    }
                                    let _ = std::fs::remove_file(&dest);
                                }
                                if let Some(parent) = dest.parent() {
                                    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                                }
                                write_symlink_or_virtual(&target, &dest, &mut symlinks_supported)?;
                                stats.symlinks += 1;
                                if (stats.files + stats.symlinks).is_multiple_of(256) {
                                    on_progress(&stats);
                                }
                            }
                        }
                    }
                    apfs::EntryKind::File => {
                        let existing_meta = std::fs::symlink_metadata(&dest);
                        if !overwrite && existing_meta.is_ok() {
                            continue;
                        }
                        if existing_meta.as_ref().is_ok_and(|m| m.is_dir()) {
                            continue;
                        }
                        if overwrite
                            && existing_meta
                                .as_ref()
                                .is_ok_and(|m| m.file_type().is_symlink())
                        {
                            let _ = std::fs::remove_file(&dest);
                        }
                        let max_bytes = max_bytes_for(guest_rel, &entry.name);
                        struct LazyFileWriter<'a> {
                            dest: &'a Path,
                            writer: Option<std::io::BufWriter<File>>,
                        }
                        impl std::io::Write for LazyFileWriter<'_> {
                            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                                if self.writer.is_none() {
                                    if let Some(parent) = self.dest.parent() {
                                        std::fs::create_dir_all(parent)?;
                                    }
                                    self.writer = Some(std::io::BufWriter::new(File::create(self.dest)?));
                                }
                                self.writer.as_mut().unwrap().write(buf)
                            }
                            fn flush(&mut self) -> std::io::Result<()> {
                                if let Some(w) = self.writer.as_mut() {
                                    w.flush()
                                } else {
                                    Ok(())
                                }
                            }
                        }
                        let mut out = LazyFileWriter {
                            dest: &dest,
                            writer: None,
                        };
                        let res = {
                            let vol = self
                                .volumes
                                .get_mut(vol_idx)
                                .ok_or("APFS volume index out of range")?;
                            vol.read_file_to_by_inode_limited(entry.oid, &mut out, max_bytes)
                        };
                        let wrote_empty = out.writer.is_none();
                        let created_path = !wrote_empty;
                        if let Some(mut bw) = out.writer.take() {
                            let _ = std::io::Write::flush(&mut bw);
                            if res.as_ref().is_ok_and(|&w| w >= 256 * 1024) {
                                drop_file_page_cache(bw.get_ref());
                            }
                        }
                        drop(out);
                        match res {
                            Ok(written) => {
                                if wrote_empty {
                                    if let Some(parent) = dest.parent() {
                                        std::fs::create_dir_all(parent)
                                            .map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
                                    }
                                    File::create(&dest)
                                        .map_err(|e| format!("create {}: {e}", dest.display()))?;
                                }
                                stats.files += 1;
                                stats.bytes += written;
                                if (stats.files + stats.symlinks).is_multiple_of(256) {
                                    on_progress(&stats);
                                }
                            }
                            Err(apfs::ApfsError::OutputTooLarge { .. }) => {
                                if created_path {
                                    let _ = std::fs::remove_file(&dest);
                                }
                                stats.skipped_entries += 1;
                            }
                            Err(apfs::ApfsError::FileNotFound(_))
                            | Err(apfs::ApfsError::NotADirectory(_)) => {
                                if created_path {
                                    let _ = std::fs::remove_file(&dest);
                                }
                            }
                            Err(e) => {
                                if created_path {
                                    let _ = std::fs::remove_file(&dest);
                                }
                                return Err(format!("APFS extract '{guest_rel}': {e}"));
                            }
                        }
                    }
                }
            }
        }
        on_progress(&stats);
        Ok(stats)
    }

    /// Stream an APFS volume in a single globally `oid`-sorted sweep (ideal for
    /// on-demand random-access AEA DMGs):
    /// 1. Walk the APFS directory tree once (B-tree stays hot in `ContainerSlice`'s
    ///    8 MiB block cache) collecting all symlinks and regular files (~18 MB for 250k entries).
    /// 2. Sort all symlinks and files globally by inode OID so both Catalog B-tree
    ///    leaves and 1 MiB AEA data segments are read in ONE monotonic sweep with
    ///    multi-core sequential prefetch — eliminating cross-batch LRU thrashing.
    #[allow(clippy::too_many_arguments)]
    pub fn extract_volume_streaming<F, L, S, SE, P>(
        &mut self,
        vol_idx: usize,
        local_root: &Path,
        spill_path: &Path,
        overwrite_local: bool,
        mut should_skip: F,
        mut max_bytes_for: L,
        mut should_stage_local: S,
        mut on_stream_entry: SE,
        mut on_progress: P,
    ) -> Result<FullExtractStats>
    where
        F: FnMut(&str, &str, bool) -> bool,
        L: FnMut(&str, &str) -> Option<u64>,
        S: FnMut(&str, &str) -> bool,
        SE: FnMut(&str, StreamedPayload<'_>) -> Result<()>,
        P: FnMut(&FullExtractStats),
    {
        const INLINE_BUFFER_LIMIT: usize = 4 * 1024 * 1024;

        let mut stats = FullExtractStats::default();
        let root_oid = {
            let vol = self
                .volumes
                .get_mut(vol_idx)
                .ok_or("APFS volume index out of range")?;
            vol.root_inode()
        };
        // Phase 1: Single physical-block-sorted pass over OMAP + Catalog + FEXT B-trees.
        // Replaces ~275,000 individual B-tree/OMAP descents and millions of Fletcher-64
        // checksums with ONE linear leaf sweep (~2–4s) and gives exact physical block
        // numbers so Phase 3 reads every file payload in strict monotonic disk order.
        let mut bulk = {
            let vol = self
                .volumes
                .get_mut(vol_idx)
                .ok_or("APFS volume index out of range")?;
            vol.scan_bulk_index()
                .map_err(|e| format!("APFS bulk catalog scan failed: {e}"))?
        };
        super::check_cancelled()?;

        let mut stack: Vec<(u64, String)> = vec![(root_oid, String::new())];
        let mut visited_dirs: std::collections::HashSet<u64> =
            std::collections::HashSet::with_capacity(bulk.drecs.len().min(65_536));
        visited_dirs.insert(root_oid);
        let mut symlinks_supported = true;
        let mut all_symlinks: Vec<(u64, String, String)> = Vec::new();
        let mut all_files: Vec<(u64, u64, String, String)> = Vec::new();
        let mut all_lproj_dirs: Vec<String> = Vec::new();
        let mut reusable_buf: Vec<u8> = Vec::with_capacity(256 * 1024);

        let mut walked_entries = 0usize;
        while let Some((dir_oid, cur_rel)) = stack.pop() {
            let Some(entries) = bulk.drecs.remove(&dir_oid) else {
                continue;
            };
            for entry in entries {
                walked_entries += 1;
                if walked_entries.is_multiple_of(4096) {
                    super::check_cancelled()?;
                }
                if entry.name == "."
                    || entry.name == ".."
                    || entry.name.is_empty()
                    || entry.name.contains('/')
                    || entry.name.contains("..")
                {
                    continue;
                }
                let raw_rel = if cur_rel.is_empty() {
                    entry.name.clone()
                } else {
                    format!("{cur_rel}/{}", entry.name)
                };
                if entry.kind == apfs::EntryKind::Directory && raw_rel == "System/Cryptexes/OS" {
                    if visited_dirs.insert(entry.oid) {
                        stack.push((entry.oid, String::new()));
                    }
                    continue;
                }
                if entry.kind == apfs::EntryKind::Directory
                    && (raw_rel == "private/var/staged_system_apps"
                        || raw_rel == "var/staged_system_apps")
                {
                    // Stage all removable system apps (`AppStore.app`, `Calculator.app`,
                    // `Weather.app`, `Photos.app`, `EmojiPoster.app`, etc.) directly into
                    // `/Applications` so streaming shards match `stage_system_apps()`.
                    if visited_dirs.insert(entry.oid) {
                        stack.push((entry.oid, "Applications".to_string()));
                    }
                    continue;
                }
                let guest_rel = raw_rel
                    .strip_prefix("System/Cryptexes/OS/")
                    .unwrap_or(&raw_rel);
                let is_dir = entry.kind == apfs::EntryKind::Directory;
                if should_skip(guest_rel, &entry.name, is_dir) {
                    stats.skipped_entries += 1;
                    continue;
                }
                match entry.kind {
                    apfs::EntryKind::Directory => {
                        if visited_dirs.insert(entry.oid) {
                            let is_empty = bulk
                                .drecs
                                .get(&entry.oid)
                                .map(|children| children.is_empty())
                                .unwrap_or(true);
                            if is_empty
                                && entry
                                    .name
                                    .to_ascii_lowercase()
                                    .ends_with(".lproj")
                            {
                                all_lproj_dirs.push(guest_rel.to_string());
                            }
                            stack.push((entry.oid, raw_rel));
                        }
                    }
                    apfs::EntryKind::Symlink => {
                        all_symlinks.push((entry.oid, guest_rel.to_string(), entry.name));
                    }
                    apfs::EntryKind::File => {
                        let first_phys_block = if let Some(ino) = bulk.inodes.get(&entry.oid) {
                            if bulk.compressed_oids.contains(&entry.oid) {
                                bulk.rsrc_forks
                                    .get(&entry.oid)
                                    .and_then(|(rsrc_oid, _)| bulk.extents.get(rsrc_oid))
                                    .and_then(|exts| exts.first())
                                    .map(|e| e.value.phys_block_num)
                                    .unwrap_or(0)
                            } else {
                                bulk.extents
                                    .get(&ino.private_id)
                                    .and_then(|exts| exts.first())
                                    .map(|e| e.value.phys_block_num)
                                    .unwrap_or(0)
                            }
                        } else {
                            u64::MAX
                        };
                        all_files.push((
                            first_phys_block,
                            entry.oid,
                            guest_rel.to_string(),
                            entry.name,
                        ));
                    }
                }
            }
        }
        drop(stack);
        drop(visited_dirs);
        bulk.drecs.clear();
        bulk.drecs.shrink_to_fit();

        // Phase 1b: Emit empty `.lproj` directories so CoreFoundation / NSBundle
        // discovers all supported localizations for modern `.loctable`-based bundles
        // (SpringBoard.app, Preferences.app, InternationalSettings.bundle, etc.).
        for dir_rel in all_lproj_dirs {
            if !should_stage_local(&dir_rel, "") {
                on_stream_entry(&dir_rel, StreamedPayload::EmptyDir)?;
            } else {
                let dest = local_root.join(&dir_rel);
                if overwrite_local || !dest.exists() {
                    let _ = std::fs::create_dir_all(&dest);
                }
            }
        }

        // Phase 2: Emit all symlinks directly from in-memory bulk xattr map (0 B-tree reads
        // for embedded symlinks; falls back to `read_symlink_by_inode` only if absent).
        all_symlinks.sort_unstable_by_key(|(oid, _, _)| *oid);
        for (oid, guest_rel, name) in all_symlinks {
            if (stats.files + stats.symlinks + stats.skipped_entries).is_multiple_of(256) {
                super::check_cancelled()?;
            }
            let target_opt = if let Some(cached) = bulk.symlinks.get(&oid) {
                Some(cached.clone())
            } else {
                let vol = self
                    .volumes
                    .get_mut(vol_idx)
                    .ok_or("APFS volume index out of range")?;
                match vol.read_symlink_by_inode(oid) {
                    Ok(t) => t,
                    Err(apfs::ApfsError::FileNotFound(_))
                    | Err(apfs::ApfsError::NotADirectory(_)) => None,
                    Err(e) => return Err(format!("APFS symlink '{guest_rel}': {e}")),
                }
            };
            if let Some(raw_target) = target_opt.filter(|t| !t.is_empty()) {
                let Some(target) = normalize_cryptex_symlink_target(&guest_rel, &raw_target) else {
                    stats.skipped_entries += 1;
                    continue;
                };
                // Never overwrite an already-extracted directory in `local_root` with a symlink.
                if std::fs::symlink_metadata(local_root.join(&guest_rel))
                    .is_ok_and(|m| m.is_dir())
                {
                    stats.skipped_entries += 1;
                    continue;
                }
                if should_stage_local(&guest_rel, &name) {
                    let dest = local_root.join(&guest_rel);
                    let existing_meta = std::fs::symlink_metadata(&dest);
                    let existing = existing_meta.is_ok();
                    if overwrite_local || !existing {
                        if existing {
                            if existing_meta.is_ok_and(|m| m.is_dir()) {
                                continue;
                            }
                            let _ = std::fs::remove_file(&dest);
                        }
                        if let Some(parent) = dest.parent() {
                            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                        }
                        write_symlink_or_virtual(&target, &dest, &mut symlinks_supported)?;
                    }
                } else {
                    on_stream_entry(&guest_rel, StreamedPayload::Symlink(&target))?;
                }
                stats.symlinks += 1;
                if (stats.files + stats.symlinks).is_multiple_of(512) {
                    on_progress(&stats);
                }
            }
        }
        bulk.symlinks.clear();
        bulk.symlinks.shrink_to_fit();

        // Phase 3: Globally sort ALL files by exact physical APFS block number so 1 MiB AEA
        // segments are swept monotonically in ONE pure sequential pass with 0 B-tree reads.
        all_files.sort_unstable_by_key(|(phys_blk, oid, _, _)| (*phys_blk, *oid));
        for (_phys_blk, oid, guest_rel, name) in all_files {
            if (stats.files + stats.symlinks + stats.skipped_entries).is_multiple_of(64) {
                super::check_cancelled()?;
            }
            let max_bytes = max_bytes_for(&guest_rel, &name);
            let bulk_ino = bulk.inodes.get(&oid).copied();
            let is_compressed = bulk.compressed_oids.contains(&oid);
            let decmpfs_attr = if is_compressed {
                bulk.inline_decmpfs.get(&oid).map(Vec::as_slice)
            } else {
                None
            };
            let file_exts = bulk_ino
                .as_ref()
                .and_then(|ino| bulk.extents.get(&ino.private_id))
                .map(Vec::as_slice);
            let rsrc_fork = if is_compressed {
                bulk.rsrc_forks.get(&oid).and_then(|&(rsrc_oid, rsrc_size)| {
                    bulk.extents
                        .get(&rsrc_oid)
                        .map(|exts| (exts.as_slice(), rsrc_size))
                })
            } else {
                None
            };
            if should_stage_local(&guest_rel, &name) {
                let dest = local_root.join(&guest_rel);
                let existing_meta = std::fs::symlink_metadata(&dest);
                if !overwrite_local && existing_meta.is_ok() {
                    continue;
                }
                if existing_meta.as_ref().is_ok_and(|m| m.is_dir()) {
                    continue;
                }
                if overwrite_local
                    && existing_meta
                        .as_ref()
                        .is_ok_and(|m| m.file_type().is_symlink())
                {
                    let _ = std::fs::remove_file(&dest);
                }
                struct LazyLocalWriter<'a> {
                    dest: &'a Path,
                    writer: Option<std::io::BufWriter<File>>,
                }
                impl std::io::Write for LazyLocalWriter<'_> {
                    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
                        if self.writer.is_none() {
                            if let Some(parent) = self.dest.parent() {
                                std::fs::create_dir_all(parent)?;
                            }
                            self.writer =
                                Some(std::io::BufWriter::new(File::create(self.dest)?));
                        }
                        self.writer.as_mut().unwrap().write(data)
                    }
                    fn flush(&mut self) -> std::io::Result<()> {
                        if let Some(w) = self.writer.as_mut() {
                            w.flush()
                        } else {
                            Ok(())
                        }
                    }
                }
                let mut out = LazyLocalWriter {
                    dest: &dest,
                    writer: None,
                };
                let res = {
                    let vol = self
                        .volumes
                        .get_mut(vol_idx)
                        .ok_or("APFS volume index out of range")?;
                    if let Some(ref ino) = bulk_ino {
                        vol.read_bulk_file_limited(
                            oid,
                            ino,
                            file_exts,
                            is_compressed,
                            decmpfs_attr,
                            rsrc_fork,
                            &mut out,
                            max_bytes,
                        )
                    } else {
                        vol.read_file_to_by_inode_limited(oid, &mut out, max_bytes)
                    }
                };
                let wrote_empty = out.writer.is_none();
                let created_path = !wrote_empty;
                if let Some(mut bw) = out.writer.take() {
                    let _ = std::io::Write::flush(&mut bw);
                    if res.as_ref().is_ok_and(|&w| w >= 256 * 1024) {
                        drop_file_page_cache(bw.get_ref());
                    }
                }
                drop(out);
                match res {
                    Ok(written) => {
                        if wrote_empty {
                            if let Some(parent) = dest.parent() {
                                std::fs::create_dir_all(parent).map_err(|e| {
                                    format!("mkdir {}: {e}", parent.display())
                                })?;
                            }
                            File::create(&dest).map_err(|e| {
                                format!("create {}: {e}", dest.display())
                            })?;
                        }
                        stats.files += 1;
                        stats.bytes += written;
                        if (stats.files + stats.symlinks).is_multiple_of(256) {
                            on_progress(&stats);
                        }
                    }
                    Err(apfs::ApfsError::OutputTooLarge { .. }) => {
                        if created_path {
                            let _ = std::fs::remove_file(&dest);
                        }
                        stats.skipped_entries += 1;
                    }
                    Err(apfs::ApfsError::FileNotFound(_))
                    | Err(apfs::ApfsError::NotADirectory(_)) => {
                        if created_path {
                            let _ = std::fs::remove_file(&dest);
                        }
                    }
                    Err(e) => {
                        if created_path {
                            let _ = std::fs::remove_file(&dest);
                        }
                        return Err(format!("APFS extract '{guest_rel}': {e}"));
                    }
                }
            } else {
                // Stream directly into reusable memory buffer (<= 4 MiB) or spill file
                reusable_buf.clear();
                struct HybridWriter<'a> {
                    buf: &'a mut Vec<u8>,
                    spill_path: &'a Path,
                    spill: Option<std::io::BufWriter<File>>,
                    written: u64,
                }
                impl std::io::Write for HybridWriter<'_> {
                    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
                        if self.spill.is_none()
                            && self.buf.len().saturating_add(data.len()) <= INLINE_BUFFER_LIMIT
                        {
                            self.buf.extend_from_slice(data);
                            self.written += data.len() as u64;
                            return Ok(data.len());
                        }
                        if self.spill.is_none() {
                            if let Some(parent) = self.spill_path.parent() {
                                std::fs::create_dir_all(parent)?;
                            }
                            let mut bw = std::io::BufWriter::with_capacity(
                                256 * 1024,
                                File::create(self.spill_path)?,
                            );
                            if !self.buf.is_empty() {
                                std::io::Write::write_all(&mut bw, self.buf)?;
                                self.buf.clear();
                            }
                            self.spill = Some(bw);
                        }
                        let n = self.spill.as_mut().unwrap().write(data)?;
                        self.written += n as u64;
                        Ok(n)
                    }
                    fn flush(&mut self) -> std::io::Result<()> {
                        if let Some(w) = self.spill.as_mut() {
                            w.flush()
                        } else {
                            Ok(())
                        }
                    }
                }

                let mut hw = HybridWriter {
                    buf: &mut reusable_buf,
                    spill_path,
                    spill: None,
                    written: 0,
                };
                let res = {
                    let vol = self
                        .volumes
                        .get_mut(vol_idx)
                        .ok_or("APFS volume index out of range")?;
                    if let Some(ref ino) = bulk_ino {
                        vol.read_bulk_file_limited(
                            oid,
                            ino,
                            file_exts,
                            is_compressed,
                            decmpfs_attr,
                            rsrc_fork,
                            &mut hw,
                            max_bytes,
                        )
                    } else {
                        vol.read_file_to_by_inode_limited(oid, &mut hw, max_bytes)
                    }
                };
                let used_spill = hw.spill.is_some();
                if let Some(mut bw) = hw.spill.take() {
                    let _ = std::io::Write::flush(&mut bw);
                    drop_file_page_cache(bw.get_ref());
                }
                let written_len = hw.written;
                drop(hw);
                match res {
                    Ok(written) => {
                        let emit_res = if used_spill {
                            let r = on_stream_entry(
                                &guest_rel,
                                StreamedPayload::SpillFile(spill_path, written_len),
                            );
                            let _ = std::fs::remove_file(spill_path);
                            r
                        } else {
                            on_stream_entry(
                                &guest_rel,
                                StreamedPayload::Bytes(reusable_buf.as_slice()),
                            )
                        };
                        if reusable_buf.capacity() > 1024 * 1024 {
                            reusable_buf.clear();
                            reusable_buf.shrink_to(256 * 1024);
                        }
                        emit_res?;
                        stats.files += 1;
                        stats.bytes += written;
                        if (stats.files + stats.symlinks).is_multiple_of(256) {
                            on_progress(&stats);
                        }
                    }
                    Err(apfs::ApfsError::OutputTooLarge { .. }) => {
                        if used_spill {
                            let _ = std::fs::remove_file(spill_path);
                        }
                        stats.skipped_entries += 1;
                    }
                    Err(apfs::ApfsError::FileNotFound(_))
                    | Err(apfs::ApfsError::NotADirectory(_)) => {
                        if used_spill {
                            let _ = std::fs::remove_file(spill_path);
                        }
                    }
                    Err(e) => {
                        if used_spill {
                            let _ = std::fs::remove_file(spill_path);
                        }
                        return Err(format!("APFS extract '{guest_rel}': {e}"));
                    }
                }
            }
        }
        on_progress(&stats);
        Ok(stats)
    }

    /// Incrementally extract only entries that pass `should_skip` AND `should_emit`
    /// into `dest_root` without creating empty directories for skipped subtrees.
    /// Calls `on_eligible(guest_rel)` for every non-skipped file/symlink so callers
    /// can maintain an up-to-date rootfs manifest in the same single catalog walk.
    #[allow(clippy::too_many_arguments)]
    pub fn extract_volume_incremental<F, L, D, E, P>(
        &mut self,
        vol_idx: usize,
        dest_root: &Path,
        mut should_skip: F,
        mut max_bytes_for: L,
        mut should_emit: D,
        mut on_eligible: E,
        mut on_progress: P,
    ) -> Result<FullExtractStats>
    where
        F: FnMut(&str, &str, bool) -> bool,
        L: FnMut(&str, &str) -> Option<u64>,
        D: FnMut(&str, &str, bool) -> bool,
        E: FnMut(&str),
        P: FnMut(&FullExtractStats),
    {
        let mut stats = FullExtractStats::default();
        let root_oid = {
            let vol = self
                .volumes
                .get_mut(vol_idx)
                .ok_or("APFS volume index out of range")?;
            vol.root_inode()
        };
        let mut stack = vec![(root_oid, String::new())];
        let mut symlinks_supported = true;
        let mut scanned = 0usize;
        while let Some((dir_oid, cur_rel)) = stack.pop() {
            super::check_cancelled()?;
            let entries = {
                let vol = self
                    .volumes
                    .get_mut(vol_idx)
                    .ok_or("APFS volume index out of range")?;
                match vol.list_directory_raw_by_inode(dir_oid) {
                    Ok(v) => v,
                    Err(apfs::ApfsError::FileNotFound(_))
                    | Err(apfs::ApfsError::NotADirectory(_)) => continue,
                    Err(e) => return Err(format!("APFS list_dir oid={dir_oid}: {e}")),
                }
            };
            for entry in entries {
                if scanned.is_multiple_of(64) {
                    super::check_cancelled()?;
                }
                if entry.name == "."
                    || entry.name == ".."
                    || entry.name.is_empty()
                    || entry.name.contains('/')
                {
                    continue;
                }
                let raw_rel = if cur_rel.is_empty() {
                    entry.name.clone()
                } else {
                    format!("{cur_rel}/{}", entry.name)
                };
                if entry.kind == apfs::EntryKind::Directory && raw_rel == "System/Cryptexes/OS" {
                    stack.push((entry.oid, String::new()));
                    continue;
                }
                if entry.kind == apfs::EntryKind::Directory
                    && (raw_rel == "private/var/staged_system_apps"
                        || raw_rel == "var/staged_system_apps")
                {
                    // Stage all removable system apps (`AppStore.app`, `Calculator.app`,
                    // `Weather.app`, `Photos.app`, `EmojiPoster.app`, etc.) directly into
                    // `/Applications` so streaming shards match `stage_system_apps()`.
                    stack.push((entry.oid, "Applications".to_string()));
                    continue;
                }
                let guest_rel = raw_rel
                    .strip_prefix("System/Cryptexes/OS/")
                    .unwrap_or(&raw_rel);
                let is_dir = entry.kind == apfs::EntryKind::Directory;
                if should_skip(guest_rel, &entry.name, is_dir) {
                    stats.skipped_entries += 1;
                    continue;
                }
                scanned += 1;
                if scanned.is_multiple_of(4096) {
                    on_progress(&stats);
                }
                match entry.kind {
                    apfs::EntryKind::Directory => {
                        stack.push((entry.oid, raw_rel));
                    }
                    apfs::EntryKind::Symlink => {
                        on_eligible(guest_rel);
                        if !should_emit(guest_rel, &entry.name, true) {
                            continue;
                        }
                        let target_opt = {
                            let vol = self
                                .volumes
                                .get_mut(vol_idx)
                                .ok_or("APFS volume index out of range")?;
                            match vol.read_symlink_by_inode(entry.oid) {
                                Ok(t) => t,
                                Err(apfs::ApfsError::FileNotFound(_))
                                | Err(apfs::ApfsError::NotADirectory(_)) => None,
                                Err(e) => {
                                    return Err(format!("APFS symlink '{guest_rel}': {e}"))
                                }
                            }
                        };
                        if let Some(target) = target_opt.filter(|t| !t.is_empty()) {
                            let dest = dest_root.join(guest_rel);
                            if let Some(parent) = dest.parent() {
                                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                            }
                            if std::fs::symlink_metadata(&dest).is_ok() {
                                let _ = std::fs::remove_file(&dest);
                            }
                            write_symlink_or_virtual(&target, &dest, &mut symlinks_supported)?;
                            stats.symlinks += 1;
                            if (stats.files + stats.symlinks).is_multiple_of(64) {
                                on_progress(&stats);
                            }
                        }
                    }
                    apfs::EntryKind::File => {
                        if !should_emit(guest_rel, &entry.name, false) {
                            on_eligible(guest_rel);
                            continue;
                        }
                        let dest = dest_root.join(guest_rel);
                        let max_bytes = max_bytes_for(guest_rel, &entry.name);
                        struct LazyFileWriter<'a> {
                            dest: &'a Path,
                            writer: Option<std::io::BufWriter<File>>,
                        }
                        impl std::io::Write for LazyFileWriter<'_> {
                            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                                if self.writer.is_none() {
                                    if let Some(parent) = self.dest.parent() {
                                        std::fs::create_dir_all(parent)?;
                                    }
                                    self.writer = Some(std::io::BufWriter::new(File::create(self.dest)?));
                                }
                                self.writer.as_mut().unwrap().write(buf)
                            }
                            fn flush(&mut self) -> std::io::Result<()> {
                                if let Some(w) = self.writer.as_mut() {
                                    w.flush()
                                } else {
                                    Ok(())
                                }
                            }
                        }
                        let mut out = LazyFileWriter {
                            dest: &dest,
                            writer: None,
                        };
                        let res = {
                            let vol = self
                                .volumes
                                .get_mut(vol_idx)
                                .ok_or("APFS volume index out of range")?;
                            vol.read_file_to_by_inode_limited(entry.oid, &mut out, max_bytes)
                        };
                        let wrote_empty = out.writer.is_none();
                        let created_path = !wrote_empty;
                        if let Some(mut bw) = out.writer.take() {
                            let _ = std::io::Write::flush(&mut bw);
                            if res.as_ref().is_ok_and(|&w| w >= 256 * 1024) {
                                drop_file_page_cache(bw.get_ref());
                            }
                        }
                        drop(out);
                        match res {
                            Ok(written) => {
                                if wrote_empty {
                                    if let Some(parent) = dest.parent() {
                                        std::fs::create_dir_all(parent)
                                            .map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
                                    }
                                    File::create(&dest)
                                        .map_err(|e| format!("create {}: {e}", dest.display()))?;
                                }
                                on_eligible(guest_rel);
                                stats.files += 1;
                                stats.bytes += written;
                                if (stats.files + stats.symlinks).is_multiple_of(32) {
                                    on_progress(&stats);
                                }
                            }
                            Err(apfs::ApfsError::OutputTooLarge { .. }) => {
                                if created_path {
                                    let _ = std::fs::remove_file(&dest);
                                }
                                stats.skipped_entries += 1;
                            }
                            Err(apfs::ApfsError::FileNotFound(_))
                            | Err(apfs::ApfsError::NotADirectory(_)) => {
                                if created_path {
                                    let _ = std::fs::remove_file(&dest);
                                }
                            }
                            Err(e) => {
                                if created_path {
                                    let _ = std::fs::remove_file(&dest);
                                }
                                return Err(format!("APFS extract '{guest_rel}': {e}"));
                            }
                        }
                    }
                }
            }
        }
        on_progress(&stats);
        Ok(stats)
    }
}

/// Curated iOS system app specification for fast single-pass APFS extraction.
#[derive(Clone, Copy, Debug)]
pub struct SystemAppSpec {
    pub id: &'static str,
    pub display_name: &'static str,
    pub bundle_id: &'static str,
    pub category: &'static str,
    pub recommended: bool,
    pub app_dir: &'static str,
    pub apfs_candidates: &'static [&'static str],
}

pub const SYSTEM_APP_CATALOG: &[SystemAppSpec] = &[
    SystemAppSpec {
        id: "preferences",
        display_name: "设置",
        bundle_id: "com.apple.Preferences",
        category: "核心",
        recommended: true,
        app_dir: "Preferences.app",
        apfs_candidates: &["Applications/Preferences.app", "var/staged_system_apps/Preferences.app"],
    },
    SystemAppSpec {
        id: "weather",
        display_name: "天气",
        bundle_id: "com.apple.weather",
        category: "核心",
        recommended: true,
        app_dir: "Weather.app",
        apfs_candidates: &["var/staged_system_apps/Weather.app", "Applications/Weather.app"],
    },
    SystemAppSpec {
        id: "notes",
        display_name: "备忘录",
        bundle_id: "com.apple.mobilenotes",
        category: "核心",
        recommended: true,
        app_dir: "MobileNotes.app",
        apfs_candidates: &["var/staged_system_apps/MobileNotes.app", "Applications/MobileNotes.app"],
    },
    SystemAppSpec {
        id: "photos",
        display_name: "照片",
        bundle_id: "com.apple.mobileslideshow",
        category: "核心",
        recommended: true,
        app_dir: "Photos.app",
        apfs_candidates: &[
            "var/staged_system_apps/Photos.app",
            "Applications/Photos.app",
            "Applications/MobileSlideShow.app",
        ],
    },
    SystemAppSpec {
        id: "camera",
        display_name: "相机",
        bundle_id: "com.apple.camera",
        category: "核心",
        recommended: true,
        app_dir: "Camera.app",
        apfs_candidates: &["var/staged_system_apps/Camera.app", "Applications/Camera.app"],
    },
    SystemAppSpec {
        id: "calculator",
        display_name: "计算器",
        bundle_id: "com.apple.calculator",
        category: "核心",
        recommended: true,
        app_dir: "Calculator.app",
        apfs_candidates: &["var/staged_system_apps/Calculator.app", "Applications/Calculator.app"],
    },
    SystemAppSpec {
        id: "clock",
        display_name: "时钟",
        bundle_id: "com.apple.mobiletimer",
        category: "核心",
        recommended: true,
        app_dir: "MobileTimer.app",
        apfs_candidates: &["var/staged_system_apps/MobileTimer.app", "Applications/MobileTimer.app"],
    },
    SystemAppSpec {
        id: "calendar",
        display_name: "日历",
        bundle_id: "com.apple.mobilecal",
        category: "核心",
        recommended: true,
        app_dir: "MobileCal.app",
        apfs_candidates: &["var/staged_system_apps/MobileCal.app", "Applications/MobileCal.app"],
    },
    SystemAppSpec {
        id: "reminders",
        display_name: "提醒事项",
        bundle_id: "com.apple.reminders",
        category: "核心",
        recommended: true,
        app_dir: "Reminders.app",
        apfs_candidates: &["var/staged_system_apps/Reminders.app", "Applications/Reminders.app"],
    },
    SystemAppSpec {
        id: "files",
        display_name: "文件",
        bundle_id: "com.apple.DocumentsApp",
        category: "核心",
        recommended: true,
        app_dir: "Files.app",
        apfs_candidates: &["var/staged_system_apps/Files.app", "Applications/Files.app"],
    },
    SystemAppSpec {
        id: "contacts",
        display_name: "通讯录",
        bundle_id: "com.apple.MobileAddressBook",
        category: "效率",
        recommended: false,
        app_dir: "Contacts.app",
        apfs_candidates: &["var/staged_system_apps/Contacts.app", "Applications/Contacts.app"],
    },
    SystemAppSpec {
        id: "stocks",
        display_name: "股市",
        bundle_id: "com.apple.stocks",
        category: "效率",
        recommended: false,
        app_dir: "Stocks.app",
        apfs_candidates: &["var/staged_system_apps/Stocks.app", "Applications/Stocks.app"],
    },
    SystemAppSpec {
        id: "wallet",
        display_name: "钱包",
        bundle_id: "com.apple.Passbook",
        category: "效率",
        recommended: false,
        app_dir: "Passbook.app",
        apfs_candidates: &["var/staged_system_apps/Passbook.app", "Applications/Passbook.app"],
    },
    SystemAppSpec {
        id: "voicememos",
        display_name: "语音备忘录",
        bundle_id: "com.apple.VoiceMemos",
        category: "工具",
        recommended: false,
        app_dir: "VoiceMemos.app",
        apfs_candidates: &["var/staged_system_apps/VoiceMemos.app", "Applications/VoiceMemos.app"],
    },
    SystemAppSpec {
        id: "shortcuts",
        display_name: "快捷指令",
        bundle_id: "com.apple.shortcuts",
        category: "工具",
        recommended: false,
        app_dir: "Shortcuts.app",
        apfs_candidates: &["var/staged_system_apps/Shortcuts.app", "Applications/Shortcuts.app"],
    },
    SystemAppSpec {
        id: "passwords",
        display_name: "密码",
        bundle_id: "com.apple.Passwords",
        category: "工具",
        recommended: false,
        app_dir: "Passwords.app",
        apfs_candidates: &["var/staged_system_apps/Passwords.app", "Applications/Passwords.app"],
    },
    SystemAppSpec {
        id: "journal",
        display_name: "手记",
        bundle_id: "com.apple.journal",
        category: "创作",
        recommended: false,
        app_dir: "Journal.app",
        apfs_candidates: &["var/staged_system_apps/Journal.app", "Applications/Journal.app"],
    },
    SystemAppSpec {
        id: "books",
        display_name: "图书",
        bundle_id: "com.apple.iBooks",
        category: "阅读",
        recommended: false,
        app_dir: "Books.app",
        apfs_candidates: &["var/staged_system_apps/Books.app", "Applications/Books.app"],
    },
    SystemAppSpec {
        id: "compass",
        display_name: "指南针",
        bundle_id: "com.apple.compass",
        category: "工具",
        recommended: false,
        app_dir: "Compass.app",
        apfs_candidates: &["var/staged_system_apps/Compass.app", "Applications/Compass.app"],
    },
    SystemAppSpec {
        id: "measure",
        display_name: "测距仪",
        bundle_id: "com.apple.measure",
        category: "工具",
        recommended: false,
        app_dir: "Measure.app",
        apfs_candidates: &["var/staged_system_apps/Measure.app", "Applications/Measure.app"],
    },
    SystemAppSpec {
        id: "magnifier",
        display_name: "放大器",
        bundle_id: "com.apple.Magnifier",
        category: "工具",
        recommended: false,
        app_dir: "Magnifier.app",
        apfs_candidates: &["var/staged_system_apps/Magnifier.app", "Applications/Magnifier.app"],
    },
    SystemAppSpec {
        id: "tips",
        display_name: "提示",
        bundle_id: "com.apple.tips",
        category: "工具",
        recommended: false,
        app_dir: "Tips.app",
        apfs_candidates: &["var/staged_system_apps/Tips.app", "Applications/Tips.app"],
    },
    SystemAppSpec {
        id: "translate",
        display_name: "翻译",
        bundle_id: "com.apple.Translate",
        category: "工具",
        recommended: false,
        app_dir: "SequoiaTranslator.app",
        apfs_candidates: &["var/staged_system_apps/SequoiaTranslator.app", "Applications/Translate.app"],
    },
    SystemAppSpec {
        id: "preview",
        display_name: "预览",
        bundle_id: "com.apple.Preview",
        category: "效率",
        recommended: false,
        app_dir: "Preview.app",
        apfs_candidates: &["var/staged_system_apps/Preview.app", "Applications/Preview.app"],
    },
];

/// Extract all curated iOS system `.app` bundles from an already-open `ApfsReader`
/// into `output_dir/<AppName>.app`, skipping already-extracted bundles and heavy
/// `PlugIns`/`_CodeSignature` subtrees for fast on-device performance.
pub fn extract_system_apps_from_reader(reader: &mut ApfsReader, output_dir: &Path) -> Result<usize> {
    std::fs::create_dir_all(output_dir).map_err(|e| e.to_string())?;
    let total = SYSTEM_APP_CATALOG.len().max(1);
    let mut extracted = 0usize;
    let skip_dirs = ["PlugIns", "_CodeSignature", "Watch"];

    for (idx, spec) in SYSTEM_APP_CATALOG.iter().enumerate() {
        let dest = output_dir.join(spec.app_dir);
        if dest.join("Info.plist").is_file() {
            extracted += 1;
            continue;
        }
        super::emit_progress(
            95 + ((idx * 4) / total).min(4) as u32,
            &format!("扫描镜像内置系统应用 ({}/{total})...", idx + 1),
        );
        let mut found = false;
        'cand: for &rel in spec.apfs_candidates {
            for vol_idx in 0..reader.volumes().len() {
                if reader.extract_tree_filtered(vol_idx, rel, &dest, &skip_dirs)? > 0 {
                    found = true;
                    break 'cand;
                }
            }
        }
        if found {
            super::emit_progress(
                95 + ((idx * 4) / total).min(4) as u32,
                &format!("已提取系统应用 ({}/{total}): {}", idx + 1, spec.display_name),
            );
            extracted += 1;
        } else {
            let _ = std::fs::remove_dir_all(&dest);
        }
    }
    Ok(extracted)
}

/// Extract all curated iOS system `.app` bundles from an already-decrypted RootFS DMG
/// in a single APFS pass into `output_dir/<AppName>.app`.
pub fn extract_system_apps_from_dmg(dmg_path: &Path, output_dir: &Path) -> Result<usize> {
    let mut reader = ApfsReader::open(dmg_path)?;
    extract_system_apps_from_reader(&mut reader, output_dir)
}

fn find_apfs_container_offset(image: &mut DiskImage) -> Result<u64> {
    // Direct APFS container at offset 0?
    let head = image.read_at(0, 4096)?;
    if head.get(32..36) == Some(b"NXSB") {
        return Ok(0);
    }
    // Check GPT at sector 1 (512B sectors) or block 1 (4096B sectors)
    for sector_size in [512u64, 4096u64] {
        let gpt_hdr = image.read_at(sector_size, 92)?;
        if gpt_hdr.get(0..8) != Some(b"EFI PART") {
            continue;
        }
        let entries_lba = u64le(&gpt_hdr, 72)?;
        let num_entries = u32le(&gpt_hdr, 80)? as usize;
        let entry_size = u32le(&gpt_hdr, 84)? as usize;
        if entry_size < 128 || num_entries == 0 || num_entries > 1024 {
            continue;
        }
        let entries_bytes = image.read_at(entries_lba * sector_size, num_entries * entry_size)?;
        for i in 0..num_entries {
            let e = &entries_bytes[i * entry_size..(i + 1) * entry_size];
            if e[0..16] == APFS_GPT_GUID {
                let first_lba = u64le(e, 32)?;
                return Ok(first_lba * sector_size);
            }
        }
    }
    Err("no APFS container (NXSB or APFS GPT partition) found in image".into())
}

// ============================================================================
// 3. IPSW Archive Inspection + Dual-Source (IPSW & Xcode Simulator) Resolver
// ============================================================================

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SimulatorRuntimeInfo {
    pub path: String,
    pub version: String,
    pub build: String,
    pub has_fonts: bool,
    pub has_metallib: bool,
    pub has_sfsymbols: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IpswSummary {
    pub path: String,
    pub product_version: String,
    pub build_version: String,
    pub system_os_member: Option<String>,
    pub rootfs_member: Option<String>,
    pub ramdisk_member: Option<String>,
    pub file_size: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourceResolution {
    pub relative_path: String,
    pub source_kind: String, // "ipsw-apfs" | "local-firmware" | "xcode-simulator" | "missing"
    pub staged_path: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SysrootExtractionReport {
    pub target_build: String,
    pub output_dir: String,
    pub total_files: usize,
    pub from_ipsw: usize,
    pub from_simulator: usize,
    pub missing: Vec<String>,
    pub items: Vec<ResourceResolution>,
}

/// Extract a single ZIP member (such as SystemOS `.dmg` or `.dmg.aea`) from a local `.ipsw`.
pub fn extract_ipsw_member(ipsw_path: &Path, member: &str, out_path: &Path) -> Result<()> {
    use std::io::Write as _;
    let file = File::open(ipsw_path)
        .map_err(|e| format!("open IPSW {}: {e}", ipsw_path.display()))?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| format!("invalid IPSW zip: {e}"))?;
    let stored_span = {
        let entry = zip
            .by_name(member)
            .map_err(|e| format!("member '{member}' missing in IPSW: {e}"))?;
        if entry.compression() == zip::CompressionMethod::Stored {
            Some((entry.data_start(), entry.size()))
        } else {
            None
        }
    };
    if let Some(parent) = out_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let tmp = out_path.with_extension("extracting");
    let mut out = File::create(&tmp).map_err(|e| format!("create {}: {e}", tmp.display()))?;
    if let Some((data_start, total_size)) = stored_span {
        drop(zip);
        let mut raw = File::open(ipsw_path)
            .map_err(|e| format!("reopen IPSW {}: {e}", ipsw_path.display()))?;
        raw.seek(SeekFrom::Start(data_start))
            .map_err(|e| format!("seek IPSW {member} @{data_start}: {e}"))?;
        let mut limited = raw.take(total_size);
        let copied = std::io::copy(&mut limited, &mut out).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            format!("extract stored IPSW member {member} failed: {e}")
        })?;
        if copied != total_size {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!(
                "truncated IPSW member {member}: expected {total_size} bytes, got {copied}"
            ));
        }
    } else {
        let mut entry = zip
            .by_name(member)
            .map_err(|e| format!("member '{member}' missing in IPSW: {e}"))?;
        if let Err(e) = std::io::copy(&mut entry, &mut out) {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!(
                "解压 IPSW 内 {member} 失败（文件可能下载不完整或已损坏，请重新下载 IPSW）: {e}"
            ));
        }
    }
    out.flush().map_err(|e| e.to_string())?;
    drop(out);
    std::fs::rename(&tmp, out_path).map_err(|e| e.to_string())?;
    Ok(())
}

/// Verify the ZIP CRC32 integrity of critical IPSW members (`BuildManifest.plist`,
/// `Cryptex1,SystemOS`, and `OS` RootFS) by streaming them through `zip`'s CRC32 checker.
pub fn verify_ipsw_integrity(ipsw_path: &Path) -> Result<()> {
    let summary = inspect_ipsw(ipsw_path)?;
    let file = File::open(ipsw_path)
        .map_err(|e| format!("open IPSW {}: {e}", ipsw_path.display()))?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| format!("invalid IPSW zip: {e}"))?;

    let mut members: Vec<String> = vec!["BuildManifest.plist".into()];
    if let Some(sys) = summary.system_os_member {
        members.push(sys);
    }
    if let Some(rootfs) = summary.rootfs_member {
        if !members.contains(&rootfs) {
            members.push(rootfs);
        }
    }

    for member in members {
        let mut entry = zip
            .by_name(&member)
            .map_err(|e| format!("IPSW 缺少关键成员 {member}: {e}"))?;
        std::io::copy(&mut entry, &mut std::io::sink()).map_err(|e| {
            format!("IPSW 完整性校验失败（{member} 损坏或下载不完整）: {e}")
        })?;
    }
    Ok(())
}

// HomeView restores may list the wall model before the tabletop model.
// Use the same identity for the system image and the device tree.
fn preferred_identity(dict: &plist::Dictionary) -> Option<&plist::Dictionary> {
    let ids = dict.get("BuildIdentities")?.as_array()?;
    let mut identities = ids.iter().filter_map(plist::Value::as_dictionary);
    let first = identities.clone().next()?;
    identities.find(|id| {
        id.get("Info").and_then(plist::Value::as_dictionary)
            .and_then(|info| info.get("DeviceClass"))
            .and_then(plist::Value::as_string)
            .is_some_and(|board| board.eq_ignore_ascii_case("j490ap"))
    }).or(Some(first))
}

/// Inspect a local `.ipsw` ZIP file without extracting it to disk.
pub fn inspect_ipsw(path: &Path) -> Result<IpswSummary> {
    let file = File::open(path).map_err(|e| format!("open IPSW {}: {e}", path.display()))?;
    let file_size = file.metadata().map_err(|e| e.to_string())?.len();
    if file_size == 0 {
        return Err(format!(
            "IPSW 文件为空（0 字节），请重新下载: {}",
            path.display()
        )
        .into());
    }
    let mut zip = zip::ZipArchive::new(file).map_err(|e| {
        format!(
            "IPSW 压缩包损坏或下载不完整（ZIP 目录校验失败: {e}），请重新下载或核对文件 SHA-256: {}",
            path.display()
        )
    })?;

    let mut product_version = String::new();
    let mut build_version = String::new();
    let mut system_os_member = None;
    let mut rootfs_member = None;
    let mut ramdisk_member = None;
    let mut has_manifest = false;

    if let Ok(mut mf) = zip.by_name("BuildManifest.plist") {
        has_manifest = true;
        let mut bytes = Vec::new();
        mf.read_to_end(&mut bytes).map_err(|e| e.to_string())?;
        if let Ok(val) = plist::Value::from_reader(std::io::Cursor::new(&bytes)) {
            if let Some(dict) = val.as_dictionary() {
                product_version = dict
                    .get("ProductVersion")
                    .and_then(plist::Value::as_string)
                    .unwrap_or("")
                    .to_string();
                build_version = dict
                    .get("ProductBuildVersion")
                    .and_then(plist::Value::as_string)
                    .unwrap_or("")
                    .to_string();
                if let Some(ident) = preferred_identity(dict) {
                    if let Some(manifest) = ident.get("Manifest").and_then(plist::Value::as_dictionary)
                    {
                        let pick_path = |key: &str| -> Option<String> {
                            manifest
                                .get(key)
                                .and_then(plist::Value::as_dictionary)
                                .and_then(|m| m.get("Info"))
                                .and_then(plist::Value::as_dictionary)
                                .and_then(|i| i.get("Path"))
                                .and_then(plist::Value::as_string)
                                .map(str::to_string)
                        };
                        system_os_member = pick_path("Cryptex1,SystemOS");
                        rootfs_member = pick_path("OS");
                        ramdisk_member = pick_path("RestoreRamDisk");
                    }
                }
            }
        }
    }

    if !has_manifest {
        return Err(format!(
            "IPSW 缺少 BuildManifest.plist，可能不是有效固件或下载已损坏: {}",
            path.display()
        )
        .into());
    }
    for (label, maybe_member) in [
        ("Cryptex1,SystemOS", system_os_member.as_deref()),
        ("RootFS (OS)", rootfs_member.as_deref()),
    ] {
        if let Some(member) = maybe_member {
            let entry = zip.by_name(member).map_err(|e| {
                format!("IPSW 清单声明的 {label} ({member}) 不存在或已损坏: {e}")
            })?;
            if entry.size() == 0 {
                return Err(format!("IPSW 中的 {label} ({member}) 大小为 0 字节，固件不完整").into());
            }
        }
    }

    Ok(IpswSummary {
        path: path.to_string_lossy().into_owned(),
        product_version,
        build_version,
        system_os_member,
        rootfs_member,
        ramdisk_member,
        file_size,
    })
}

/// Dynamically discover all installed Xcode iOS Simulator RuntimeRoots on macOS
/// (no hardcoded build path). Returns an empty list on non-macOS or when Xcode is absent.
pub fn discover_xcode_simulators() -> Vec<SimulatorRuntimeInfo> {
    let mut found = Vec::new();
    let volumes_root = Path::new("/Library/Developer/CoreSimulator/Volumes");
    let Ok(entries) = std::fs::read_dir(volumes_root) else {
        return found;
    };
    for entry in entries.flatten() {
        let profiles = entry.path().join("Library/Developer/CoreSimulator/Profiles/Runtimes");
        let Ok(runtimes) = std::fs::read_dir(profiles) else {
            continue;
        };
        for rt in runtimes.flatten() {
            let root = rt.path().join("Contents/Resources/RuntimeRoot");
            let sv = root.join("System/Library/CoreServices/SystemVersion.plist");
            if !sv.is_file() {
                continue;
            }
            let (version, build) = read_system_version(&sv).unwrap_or_default();
            if version.is_empty() {
                continue;
            }
            let has_fonts = root.join(COMMON_SYSTEM_RESOURCE_FILES[0]).is_file();
            let has_metallib = root
                .join("System/Library/Frameworks/QuartzCore.framework/default.metallib")
                .is_file();
            let has_sfsymbols = root.join(BUILD_LOCKED_RESOURCE_FILES[0]).is_file();
            found.push(SimulatorRuntimeInfo {
                path: root.to_string_lossy().into_owned(),
                version,
                build,
                has_fonts,
                has_metallib,
                has_sfsymbols,
            });
        }
    }
    found.sort_by(|a, b| b.version.cmp(&a.version).then(b.build.cmp(&a.build)));
    found
}

pub fn read_system_version(plist_path: &Path) -> Result<(String, String)> {
    let val = plist::Value::from_file(plist_path).map_err(|e| e.to_string())?;
    let dict = val.as_dictionary().ok_or("SystemVersion.plist not dict")?;
    let version = dict
        .get("ProductVersion")
        .and_then(plist::Value::as_string)
        .unwrap_or("")
        .to_string();
    let build = dict
        .get("ProductBuildVersion")
        .and_then(plist::Value::as_string)
        .unwrap_or("")
        .to_string();
    Ok((version, build))
}

/// Extract required iOS system resources into `output_dir` using dual sources:
/// - `ipsw_dmg`: optional decrypted IPSW RootFS/SystemOS `.dmg` (read via APFS, zero `hdiutil`)
/// - `local_firmware_dir`: optional already-extracted firmware directory
/// - `simulator_root`: optional Xcode Simulator RuntimeRoot (accelerated source for common resources,
///   and build-locked resources ONLY if `sim_build == target_build`).
pub fn extract_sysroot_resources(
    target_build: &str,
    ipsw_dmg: Option<&Path>,
    local_firmware_dir: Option<&Path>,
    simulator_root: Option<&Path>,
    prefer_simulator_for_common: bool,
    output_dir: &Path,
) -> Result<SysrootExtractionReport> {
    let mut apfs = match ipsw_dmg {
        Some(p) if p.is_file() => Some(ApfsReader::open(p)?),
        _ => None,
    };
    extract_sysroot_resources_with_reader(
        target_build,
        apfs.as_mut(),
        local_firmware_dir,
        simulator_root,
        prefer_simulator_for_common,
        output_dir,
    )
}

/// Returns `true` if `guest_rel` (relative to `ios-root`, without leading `/`)
/// is part of the curated sysroot resource set (`COMMON_SYSTEM_RESOURCE_FILES`,
/// `BUILD_LOCKED_RESOURCE_FILES`, or `BUILD_LOCKED_RESOURCE_TREES`) so streaming
/// extractors can mirror it directly into `sysroot_dir` in-flight with zero extra
/// APFS/AEA reads.
pub fn should_mirror_to_sysroot(guest_rel: &str) -> bool {
    let rel = guest_rel.trim_start_matches('/');
    if COMMON_SYSTEM_RESOURCE_FILES.contains(&rel) || BUILD_LOCKED_RESOURCE_FILES.contains(&rel) {
        return true;
    }
    for &locked in BUILD_LOCKED_RESOURCE_FILES {
        if let Some(stripped) = locked.strip_prefix("System/Cryptexes/OS/") {
            if stripped == rel {
                return true;
            }
        }
    }
    for &tree in BUILD_LOCKED_RESOURCE_TREES {
        let prefix = tree.trim_matches('/');
        if rel == prefix
            || (rel.len() > prefix.len()
                && rel.starts_with(prefix)
                && rel.as_bytes()[prefix.len()] == b'/')
        {
            return true;
        }
    }
    false
}

pub fn extract_sysroot_resources_with_reader(
    target_build: &str,
    mut apfs: Option<&mut ApfsReader>,
    local_firmware_dir: Option<&Path>,
    simulator_root: Option<&Path>,
    prefer_simulator_for_common: bool,
    output_dir: &Path,
) -> Result<SysrootExtractionReport> {
    std::fs::create_dir_all(output_dir).map_err(|e| e.to_string())?;

    let sim_build = simulator_root
        .and_then(|r| read_system_version(&r.join("System/Library/CoreServices/SystemVersion.plist")).ok())
        .map(|(_, b)| b)
        .unwrap_or_default();
    let sim_matches_build = !target_build.is_empty() && sim_build == target_build;

    let mut items = Vec::new();
    let mut from_ipsw = 0usize;
    let mut from_simulator = 0usize;
    let mut missing = Vec::new();

    // Helper to extract a single relative file from APFS across all volumes
    let try_apfs_file = |apfs: &mut Option<&mut ApfsReader>, rel: &str, dest: &Path| -> Result<bool> {
        let Some(reader) = apfs.as_deref_mut() else {
            return Ok(false);
        };
        for vol_idx in 0..reader.volumes().len() {
            if reader.extract_file_to_path(vol_idx, rel, dest)? {
                return Ok(true);
            }
        }
        Ok(false)
    };

    let try_dir_file = |base: Option<&Path>, rel: &str, dest: &Path| -> Result<bool> {
        let Some(root) = base else {
            return Ok(false);
        };
        let src = root.join(rel);
        if !src.is_file() {
            return Ok(false);
        }
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::copy(&src, dest).map_err(|e| e.to_string())?;
        Ok(true)
    };

    // 1. Common resources (fonts, CoreEmoji, QuartzCore default.metallib)
    let total_common = COMMON_SYSTEM_RESOURCE_FILES.len();
    for (idx, &rel) in COMMON_SYSTEM_RESOURCE_FILES.iter().enumerate() {
        if idx % 6 == 0 || idx + 1 == total_common {
            let leaf = Path::new(rel)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(rel);
            crate::toolkit::emit_progress(
                95,
                &format!("提取字体与基础资源 ({}/{total_common}): {leaf}", idx + 1),
            );
        }
        let dest = output_dir.join(rel);
        if dest.is_file() {
            items.push(ResourceResolution {
                relative_path: rel.into(),
                source_kind: "cached".into(),
                staged_path: Some(dest.to_string_lossy().into_owned()),
            });
            continue;
        }
        let mut resolved = None;
        if prefer_simulator_for_common && try_dir_file(simulator_root, rel, &dest)? {
            resolved = Some("xcode-simulator");
            from_simulator += 1;
        }
        if resolved.is_none() && try_apfs_file(&mut apfs, rel, &dest)? {
            resolved = Some("ipsw-apfs");
            from_ipsw += 1;
        }
        if resolved.is_none() && try_dir_file(local_firmware_dir, rel, &dest)? {
            resolved = Some("local-firmware");
            from_ipsw += 1;
        }
        if resolved.is_none() && !prefer_simulator_for_common && try_dir_file(simulator_root, rel, &dest)? {
            resolved = Some("xcode-simulator");
            from_simulator += 1;
        }
        match resolved {
            Some(kind) => items.push(ResourceResolution {
                relative_path: rel.into(),
                source_kind: kind.into(),
                staged_path: Some(dest.to_string_lossy().into_owned()),
            }),
            None => {
                missing.push(rel.into());
                items.push(ResourceResolution {
                    relative_path: rel.into(),
                    source_kind: "missing".into(),
                    staged_path: None,
                });
            }
        }
    }

    // 2. Build-locked files (SFSymbols metadata, langid.inv, cache backing file)
    for &rel in BUILD_LOCKED_RESOURCE_FILES {
        let dest = output_dir.join(rel);
        if dest.is_file() {
            items.push(ResourceResolution {
                relative_path: rel.into(),
                source_kind: "cached".into(),
                staged_path: Some(dest.to_string_lossy().into_owned()),
            });
            continue;
        }
        let mut resolved = None;
        if try_apfs_file(&mut apfs, rel, &dest)? {
            resolved = Some("ipsw-apfs");
            from_ipsw += 1;
        } else if let Some(stripped) = rel.strip_prefix("System/Cryptexes/OS/") {
            if try_apfs_file(&mut apfs, stripped, &dest)? {
                resolved = Some("ipsw-apfs");
                from_ipsw += 1;
            }
        }
        if resolved.is_none()
            && (try_dir_file(local_firmware_dir, rel, &dest)?
                || (rel.ends_with("/dyld_shared_cache_arm64e")
                    && try_dir_file(local_firmware_dir, "cache/dyld_shared_cache_arm64e", &dest)?))
        {
            resolved = Some("local-firmware");
            from_ipsw += 1;
        } else if resolved.is_none() && sim_matches_build && try_dir_file(simulator_root, rel, &dest)? {
            resolved = Some("xcode-simulator");
            from_simulator += 1;
        }
        match resolved {
            Some(kind) => items.push(ResourceResolution {
                relative_path: rel.into(),
                source_kind: kind.into(),
                staged_path: Some(dest.to_string_lossy().into_owned()),
            }),
            None => {
                missing.push(rel.into());
                items.push(ResourceResolution {
                    relative_path: rel.into(),
                    source_kind: "missing".into(),
                    staged_path: None,
                });
            }
        }
    }

    // 3. Build-locked directory trees (UIKitCore Artwork/BoundingPathData, SFSymbols CoreGlyphs)
    let total_trees = BUILD_LOCKED_RESOURCE_TREES.len();
    for (idx, &rel) in BUILD_LOCKED_RESOURCE_TREES.iter().enumerate() {
        let leaf = Path::new(rel)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(rel);
        let tree_pct = 96 + ((idx * 3) / total_trees.max(1)) as u32;
        crate::toolkit::emit_progress(
            tree_pct.min(99),
            &format!("提取系统资源包 ({}/{total_trees}): {leaf}", idx + 1),
        );
        let dest = output_dir.join(rel);
        if dest.is_dir() && std::fs::read_dir(&dest).map(|mut d| d.next().is_some()).unwrap_or(false) {
            items.push(ResourceResolution {
                relative_path: rel.into(),
                source_kind: "cached".into(),
                staged_path: Some(dest.to_string_lossy().into_owned()),
            });
            continue;
        }
        let mut extracted_from: Option<&str> = None;
        if let Some(reader) = apfs.as_deref_mut() {
            for vol_idx in 0..reader.volumes().len() {
                if reader.extract_tree(vol_idx, rel, &dest)? > 0 {
                    extracted_from = Some("ipsw-apfs");
                    from_ipsw += 1;
                    break;
                }
            }
        }
        if extracted_from.is_none() {
            if let Some(fw) = local_firmware_dir {
                let src = fw.join(rel);
                if src.is_dir() {
                    copy_tree_recursive(&src, &dest)?;
                    extracted_from = Some("local-firmware");
                    from_ipsw += 1;
                }
            }
        }
        if extracted_from.is_none() && sim_matches_build {
            if let Some(sim) = simulator_root {
                let src = sim.join(rel);
                if src.is_dir() {
                    copy_tree_recursive(&src, &dest)?;
                    extracted_from = Some("xcode-simulator");
                    from_simulator += 1;
                }
            }
        }
        match extracted_from {
            Some(kind) => items.push(ResourceResolution {
                relative_path: rel.into(),
                source_kind: kind.into(),
                staged_path: Some(dest.to_string_lossy().into_owned()),
            }),
            None => {
                missing.push(rel.into());
                items.push(ResourceResolution {
                    relative_path: rel.into(),
                    source_kind: "missing".into(),
                    staged_path: None,
                });
            }
        }
    }

    // 4. Common directory trees (UnicodeSupport fonts, zoneinfo)
    for &rel in COMMON_SYSTEM_RESOURCE_TREES {
        let dest = output_dir.join(rel);
        if dest.is_dir() && std::fs::read_dir(&dest).map(|mut d| d.next().is_some()).unwrap_or(false) {
            items.push(ResourceResolution {
                relative_path: rel.into(),
                source_kind: "cached".into(),
                staged_path: Some(dest.to_string_lossy().into_owned()),
            });
            continue;
        }
        let mut extracted_from: Option<&str> = None;
        if prefer_simulator_for_common {
            if let Some(sim) = simulator_root {
                let src = sim.join(rel);
                if src.is_dir() {
                    copy_tree_recursive(&src, &dest)?;
                    extracted_from = Some("xcode-simulator");
                    from_simulator += 1;
                }
            }
        }
        if extracted_from.is_none() {
            if let Some(reader) = apfs.as_deref_mut() {
                for vol_idx in 0..reader.volumes().len() {
                    if reader.extract_tree(vol_idx, rel, &dest)? > 0 {
                        extracted_from = Some("ipsw-apfs");
                        from_ipsw += 1;
                        break;
                    }
                }
            }
        }
        if extracted_from.is_none() {
            if let Some(fw) = local_firmware_dir {
                let src = fw.join(rel);
                if src.is_dir() {
                    copy_tree_recursive(&src, &dest)?;
                    extracted_from = Some("local-firmware");
                    from_ipsw += 1;
                }
            }
        }
        if extracted_from.is_none() && !prefer_simulator_for_common {
            if let Some(sim) = simulator_root {
                let src = sim.join(rel);
                if src.is_dir() {
                    copy_tree_recursive(&src, &dest)?;
                    extracted_from = Some("xcode-simulator");
                    from_simulator += 1;
                }
            }
        }
        if let Some(kind) = extracted_from {
            items.push(ResourceResolution {
                relative_path: rel.into(),
                source_kind: kind.into(),
                staged_path: Some(dest.to_string_lossy().into_owned()),
            });
        }
    }

    Ok(SysrootExtractionReport {
        target_build: target_build.into(),
        output_dir: output_dir.to_string_lossy().into_owned(),
        total_files: items.len(),
        from_ipsw,
        from_simulator,
        missing,
        items,
    })
}

/// Extract all `dyld_shared_cache_arm64e*` split files plus `/usr/lib/dyld` and
/// `/usr/lib/libobjc-trampolines.dylib` from an already-open `ApfsReader`.
pub fn extract_cache_from_apfs_reader(
    reader: &mut ApfsReader,
    out_dir: &Path,
) -> Result<BTreeMap<String, PathBuf>> {
    let mut extracted = BTreeMap::new();
    std::fs::create_dir_all(out_dir).map_err(|e| e.to_string())?;

    for vol_idx in 0..reader.volumes().len() {
        for &cache_dir in CACHE_SEARCH_DIRS {
            if let Some(entries) = reader.list_dir(vol_idx, cache_dir)? {
                for entry in entries {
                    if !entry.is_dir
                        && entry.name.starts_with("dyld_shared_cache_arm64e")
                        && !entry.name.ends_with(".symbols")
                    {
                        let rel = format!("{cache_dir}/{}", entry.name);
                        let dest = out_dir.join("cache").join(&entry.name);
                        if dest.is_file() && dest.metadata().map(|m| m.len()).unwrap_or(0) > 0 {
                            extracted.insert(rel, dest);
                            continue;
                        }
                        if reader.extract_file_to_path(vol_idx, &rel, &dest)? {
                            extracted.insert(rel, dest);
                        }
                    }
                }
            }
        }
        for rel in ["usr/lib/dyld", "usr/lib/libobjc-trampolines.dylib"] {
            if extracted.contains_key(rel) {
                continue;
            }
            let dest = out_dir.join(rel);
            if reader.extract_file_to_path(vol_idx, rel, &dest)? {
                extracted.insert(rel.into(), dest);
            }
        }
    }
    if extracted.is_empty() {
        return Err("no dyld shared cache or usr/lib/dyld found in APFS image".into());
    }
    Ok(extracted)
}

/// Extract `dyld_shared_cache_arm64e*`, `/usr/lib/dyld`, and
/// `/usr/lib/libobjc-trampolines.dylib` from a decrypted `.dmg` directly via
/// our APFS reader (zero `hdiutil`!).
pub fn extract_cache_from_dmg_no_hdiutil(dmg: &Path, out_dir: &Path) -> Result<BTreeMap<String, PathBuf>> {
    let mut reader = ApfsReader::open(dmg)?;
    extract_cache_from_apfs_reader(&mut reader, out_dir)
}

fn copy_tree_recursive(src: &Path, dst: &Path) -> Result<()> {
    std::fs::create_dir_all(dst).map_err(|e| e.to_string())?;
    for entry in std::fs::read_dir(src).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if from.is_dir() {
            copy_tree_recursive(&from, &to)?;
        } else if from.is_file() {
            std::fs::copy(&from, &to).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{write::ZlibEncoder, Compression};
    use std::io::Write;

    /// Build a minimal valid synthetic APFS container (6 blocks of 4 KiB) containing
    /// one volume with `/usr/lib/dyld` = `b"SYNTHETIC_DYLD"` to verify our pure-Rust
    /// APFS B-tree + extent reader end-to-end without `hdiutil`.
    fn build_synthetic_apfs_image() -> Vec<u8> {
        const BTNODE_ROOT: u16 = 0x0001;
        const BTNODE_LEAF: u16 = 0x0002;
        const BTNODE_FIXED_KV_SIZE: u16 = 0x0004;
        const APFS_OBJ_TYPE_SHIFT: u32 = 60;
        const APFS_TYPE_INODE: u8 = 3;
        const APFS_TYPE_FILE_EXTENT: u8 = 8;
        const APFS_TYPE_DIR_REC: u8 = 9;
        const APFS_ROOT_DIR_INO: u64 = 2;

        let bs = 4096usize;
        let mut img = vec![0u8; bs * 8];
        let stamp_cksum = |img: &mut [u8], paddr: usize| {
            let b = &mut img[paddr * bs..(paddr + 1) * bs];
            let cksum = apfs::fletcher::fletcher64(&b[8..]);
            b[0..8].copy_from_slice(&cksum.to_le_bytes());
        };

        // Helper to write a root leaf fixed-KV omap node at `paddr`
        let write_omap_leaf = |img: &mut [u8], paddr: usize, entries: &[(u64, u64)]| {
            let b = &mut img[paddr * bs..(paddr + 1) * bs];
            b[32..34].copy_from_slice(&(BTNODE_ROOT | BTNODE_LEAF | BTNODE_FIXED_KV_SIZE).to_le_bytes());
            b[36..40].copy_from_slice(&(entries.len() as u32).to_le_bytes());
            let toc_len = entries.len() * 4;
            b[40..42].copy_from_slice(&0u16.to_le_bytes()); // toc_off
            b[42..44].copy_from_slice(&(toc_len as u16).to_le_bytes());
            let key_base = 56 + toc_len;
            let val_end = bs - 40;
            // btree_info_t at val_end: bt_node_size = 4096, bt_key_size = 16, bt_val_size = 16
            b[val_end + 4..val_end + 8].copy_from_slice(&4096u32.to_le_bytes());
            b[val_end + 8..val_end + 12].copy_from_slice(&16u32.to_le_bytes());
            b[val_end + 12..val_end + 16].copy_from_slice(&16u32.to_le_bytes());
            for (i, &(oid, phys)) in entries.iter().enumerate() {
                let k_off = i * 16;
                let v_off = (i + 1) * 16;
                b[56 + i * 4..56 + i * 4 + 2].copy_from_slice(&(k_off as u16).to_le_bytes());
                b[56 + i * 4 + 2..56 + i * 4 + 4].copy_from_slice(&(v_off as u16).to_le_bytes());
                b[key_base + k_off..key_base + k_off + 8].copy_from_slice(&oid.to_le_bytes());
                b[key_base + k_off + 8..key_base + k_off + 16].copy_from_slice(&1u64.to_le_bytes());
                let vs = val_end - v_off;
                b[vs..vs + 4].copy_from_slice(&0u32.to_le_bytes());
                b[vs + 4..vs + 8].copy_from_slice(&4096u32.to_le_bytes());
                b[vs + 8..vs + 16].copy_from_slice(&phys.to_le_bytes());
            }
        };

        // Block 0: NXSB superblock
        img[24..28].copy_from_slice(&1u32.to_le_bytes()); // OBJECT_TYPE_NX_SUPERBLOCK
        img[32..36].copy_from_slice(b"NXSB");
        img[36..40].copy_from_slice(&4096u32.to_le_bytes());
        img[40..48].copy_from_slice(&8u64.to_le_bytes()); // nx_block_count = 8
        img[160..168].copy_from_slice(&1u64.to_le_bytes()); // nx_omap_oid = block 1
        img[180..184].copy_from_slice(&1u32.to_le_bytes()); // nx_max_file_systems = 1
        img[184..192].copy_from_slice(&100u64.to_le_bytes()); // nx_fs_oid[0] = 100
        stamp_cksum(&mut img, 0);

        // Block 1: Container omap_phys_t -> tree at block 2
        img[bs + 24..bs + 28].copy_from_slice(&0x0bu32.to_le_bytes()); // OBJECT_TYPE_OMAP
        img[bs + 48..bs + 56].copy_from_slice(&2u64.to_le_bytes());
        stamp_cksum(&mut img, 1);
        // Block 2: Container omap B-tree: oid 100 -> block 3 (APSB)
        img[2 * bs + 24..2 * bs + 28].copy_from_slice(&0x02u32.to_le_bytes()); // OBJECT_TYPE_BTREE
        write_omap_leaf(&mut img, 2, &[(100, 3)]);
        stamp_cksum(&mut img, 2);

        // Block 3: APSB volume superblock
        let voff = 3 * bs;
        img[voff + 24..voff + 28].copy_from_slice(&0x0du32.to_le_bytes()); // OBJECT_TYPE_FS
        img[voff + 32..voff + 36].copy_from_slice(b"APSB");
        img[voff + 128..voff + 136].copy_from_slice(&4u64.to_le_bytes()); // vol omap = block 4
        img[voff + 136..voff + 144].copy_from_slice(&200u64.to_le_bytes()); // root tree oid = 200
        img[voff + 704..voff + 712].copy_from_slice(b"SystemOS");
        stamp_cksum(&mut img, 3);

        // Block 4: Volume omap_phys_t -> tree at block 5
        img[4 * bs + 24..4 * bs + 28].copy_from_slice(&0x0bu32.to_le_bytes()); // OBJECT_TYPE_OMAP
        img[4 * bs + 48..4 * bs + 56].copy_from_slice(&5u64.to_le_bytes());
        stamp_cksum(&mut img, 4);
        // Block 5: Volume omap B-tree: oid 200 -> block 6 (FS catalog leaf)
        img[5 * bs + 24..5 * bs + 28].copy_from_slice(&0x02u32.to_le_bytes()); // OBJECT_TYPE_BTREE
        write_omap_leaf(&mut img, 5, &[(200, 6)]);
        stamp_cksum(&mut img, 5);

        // Block 7: File payload for `/hello.txt`
        let payload = b"SYNTHETIC_APFS_OK";
        img[7 * bs..7 * bs + payload.len()].copy_from_slice(payload);

        // Block 6: Variable-KV FS catalog root leaf with:
        //   - DIR_REC parent=2, name="hello.txt" -> inode 10
        //   - INODE ino=10 -> private_id=10, dstream size=payload.len()
        //   - FILE_EXTENT oid=10, logical=0 -> len=4096, phys=7
        let mut recs: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
        {
            let mut k = Vec::new();
            let hdr = ((APFS_TYPE_DIR_REC as u64) << APFS_OBJ_TYPE_SHIFT) | APFS_ROOT_DIR_INO;
            k.extend_from_slice(&hdr.to_le_bytes());
            let name = b"hello.txt\0";
            k.extend_from_slice(&(name.len() as u32).to_le_bytes());
            k.extend_from_slice(name);
            let mut v = Vec::new();
            v.extend_from_slice(&10u64.to_le_bytes()); // file_id
            v.extend_from_slice(&0u64.to_le_bytes()); // date_added
            v.extend_from_slice(&8u16.to_le_bytes()); // DT_REG = 8
            recs.push((k, v));
        }
        {
            let mut k = Vec::new();
            let hdr = ((APFS_TYPE_INODE as u64) << APFS_OBJ_TYPE_SHIFT) | 10;
            k.extend_from_slice(&hdr.to_le_bytes());
            let mut v = vec![0u8; 92];
            v[8..16].copy_from_slice(&10u64.to_le_bytes()); // private_id
            // mode = S_IFREG (0x8000) | 0o644 at offset 80
            v[80..82].copy_from_slice(&(0x81a4u16).to_le_bytes());
            // xf_blob_t: 1 ext, type=8 (DSTREAM), size=40, value=j_dstream_t{size=payload.len(), ...}
            v.extend_from_slice(&1u16.to_le_bytes());
            v.extend_from_slice(&40u16.to_le_bytes());
            v.push(8); // INO_EXT_TYPE_DSTREAM
            v.push(0);
            v.extend_from_slice(&40u16.to_le_bytes());
            let mut dstream = [0u8; 40];
            dstream[0..8].copy_from_slice(&(payload.len() as u64).to_le_bytes());
            dstream[8..16].copy_from_slice(&4096u64.to_le_bytes());
            v.extend_from_slice(&dstream);
            recs.push((k, v));
        }
        {
            let mut k = Vec::new();
            let hdr = ((APFS_TYPE_FILE_EXTENT as u64) << APFS_OBJ_TYPE_SHIFT) | 10;
            k.extend_from_slice(&hdr.to_le_bytes());
            k.extend_from_slice(&0u64.to_le_bytes()); // logical_addr
            let mut v = Vec::new();
            v.extend_from_slice(&4096u64.to_le_bytes());
            v.extend_from_slice(&7u64.to_le_bytes()); // phys_block = 7
            v.extend_from_slice(&0u64.to_le_bytes());
            recs.push((k, v));
        }
        let b = &mut img[6 * bs..7 * bs];
        b[32..34].copy_from_slice(&(BTNODE_ROOT | BTNODE_LEAF).to_le_bytes());
        b[36..40].copy_from_slice(&(recs.len() as u32).to_le_bytes());
        let toc_len = recs.len() * 8;
        b[40..42].copy_from_slice(&0u16.to_le_bytes());
        b[42..44].copy_from_slice(&(toc_len as u16).to_le_bytes());
        let key_base = 56 + toc_len;
        let val_end = bs - 40;
        b[val_end + 4..val_end + 8].copy_from_slice(&4096u32.to_le_bytes());
        let mut k_cur = 0usize;
        let mut v_cur = 0usize;
        for (i, (k, v)) in recs.iter().enumerate() {
            v_cur += v.len();
            b[56 + i * 8..56 + i * 8 + 2].copy_from_slice(&(k_cur as u16).to_le_bytes());
            b[56 + i * 8 + 2..56 + i * 8 + 4].copy_from_slice(&(k.len() as u16).to_le_bytes());
            b[56 + i * 8 + 4..56 + i * 8 + 6].copy_from_slice(&(v_cur as u16).to_le_bytes());
            b[56 + i * 8 + 6..56 + i * 8 + 8].copy_from_slice(&(v.len() as u16).to_le_bytes());
            b[key_base + k_cur..key_base + k_cur + k.len()].copy_from_slice(k);
            b[val_end - v_cur..val_end - v_cur + v.len()].copy_from_slice(v);
            k_cur += k.len();
        }
        stamp_cksum(&mut img, 6);
        img
    }

    #[test]
    fn reads_apfs_through_zlib_udif_dmg_without_hdiutil() {
        let raw_apfs = build_synthetic_apfs_image();
        let sectors = (raw_apfs.len() / 512) as u64;

        // Compress into a UDIF zlib chunk
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
        enc.write_all(&raw_apfs).unwrap();
        let comp = enc.finish().unwrap();

        // Build mish table (204 header + 2*40 chunk entries)
        let mut mish = vec![0u8; 204 + 80];
        mish[0..4].copy_from_slice(b"mish");
        mish[8..16].copy_from_slice(&0u64.to_be_bytes());
        mish[16..24].copy_from_slice(&sectors.to_be_bytes());
        mish[200..204].copy_from_slice(&2u32.to_be_bytes());
        // Chunk 0: zlib
        mish[204..208].copy_from_slice(&0x8000_0005u32.to_be_bytes());
        mish[212..220].copy_from_slice(&0u64.to_be_bytes());
        mish[220..228].copy_from_slice(&sectors.to_be_bytes());
        mish[228..236].copy_from_slice(&0u64.to_be_bytes());
        mish[236..244].copy_from_slice(&(comp.len() as u64).to_be_bytes());
        // Chunk 1: terminator
        mish[244..248].copy_from_slice(&0xffff_ffffu32.to_be_bytes());

        let mut blkx_entry = plist::Dictionary::new();
        blkx_entry.insert("Name".into(), plist::Value::String("APFS".into()));
        blkx_entry.insert("Data".into(), plist::Value::Data(mish));
        let mut rfork = plist::Dictionary::new();
        rfork.insert("blkx".into(), plist::Value::Array(vec![plist::Value::Dictionary(blkx_entry)]));
        let mut root_plist = plist::Dictionary::new();
        root_plist.insert("resource-fork".into(), plist::Value::Dictionary(rfork));
        let mut xml = Vec::new();
        plist::Value::Dictionary(root_plist)
            .to_writer_xml(&mut xml)
            .unwrap();

        let mut dmg = Vec::new();
        dmg.extend_from_slice(&comp);
        let xml_off = dmg.len() as u64;
        dmg.extend_from_slice(&xml);
        let mut koly = [0u8; 512];
        koly[0..4].copy_from_slice(b"koly");
        koly[24..32].copy_from_slice(&0u64.to_be_bytes());
        koly[216..224].copy_from_slice(&xml_off.to_be_bytes());
        koly[224..232].copy_from_slice(&(xml.len() as u64).to_be_bytes());
        dmg.extend_from_slice(&koly);

        let dir = std::env::temp_dir().join(format!("hm-apfs-dmg-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let dmg_path = dir.join("test.dmg");
        std::fs::write(&dmg_path, &dmg).unwrap();

        let mut reader = ApfsReader::open(&dmg_path).unwrap();
        assert_eq!(reader.volumes().len(), 1);
        assert_eq!(reader.volumes()[0].name, "SystemOS");
        let bytes = reader.read_file(0, "hello.txt").unwrap().unwrap();
        assert_eq!(bytes, b"SYNTHETIC_APFS_OK");

        let out_kept = dir.join("out_kept");
        let kept_stats = reader
            .extract_volume_filtered(0, &out_kept, true, |_, _, _| false, |_| {})
            .unwrap();
        assert_eq!(kept_stats.files, 1);
        assert_eq!(
            std::fs::read(out_kept.join("hello.txt")).unwrap(),
            b"SYNTHETIC_APFS_OK"
        );

        let out_skipped = dir.join("out_skipped");
        let skip_stats = reader
            .extract_volume_filtered(0, &out_skipped, true, |rel, _, _| rel == "hello.txt", |_| {})
            .unwrap();
        assert_eq!(skip_stats.files, 0);
        assert_eq!(skip_stats.skipped_entries, 1);
        assert!(!out_skipped.join("hello.txt").exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dual_source_blocks_mismatched_simulator_build_for_sfsymbols() {
        let dir = std::env::temp_dir().join(format!("hm-dual-src-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let sim = dir.join("sim");
        let out = dir.join("out");
        std::fs::create_dir_all(sim.join("System/Library/CoreServices")).unwrap();
        let mut sv = plist::Dictionary::new();
        sv.insert("ProductVersion".into(), plist::Value::String("27.0".into()));
        sv.insert("ProductBuildVersion".into(), plist::Value::String("24A434".into()));
        plist::Value::Dictionary(sv)
            .to_file_xml(sim.join("System/Library/CoreServices/SystemVersion.plist"))
            .unwrap();

        // Populate one common file and one build-locked file in Simulator
        let font = sim.join(COMMON_SYSTEM_RESOURCE_FILES[0]);
        std::fs::create_dir_all(font.parent().unwrap()).unwrap();
        std::fs::write(&font, b"FONT").unwrap();
        let sfs_rel = "System/Library/PrivateFrameworks/SFSymbols.framework/Info.plist";
        assert!(BUILD_LOCKED_RESOURCE_FILES.contains(&sfs_rel));
        let sfs = sim.join(sfs_rel);
        std::fs::create_dir_all(sfs.parent().unwrap()).unwrap();
        std::fs::write(&sfs, b"SFS_24A434").unwrap();

        // Target build is 24A437 (mismatch!) -> font allowed, SFSymbols rejected
        let rep = extract_sysroot_resources("24A437", None, None, Some(&sim), true, &out).unwrap();
        assert_eq!(rep.from_simulator, 1);
        assert!(out.join(COMMON_SYSTEM_RESOURCE_FILES[0]).is_file());
        assert!(!out.join(sfs_rel).is_file());
        assert!(rep.missing.contains(&sfs_rel.to_string()));

        // Target build matches 24A434 -> font, SFSymbols and the build-locked
        // SystemVersion.plist are all taken from the Simulator
        let out2 = dir.join("out2");
        let rep2 = extract_sysroot_resources("24A434", None, None, Some(&sim), true, &out2).unwrap();
        assert_eq!(rep2.from_simulator, 3);
        assert!(out2.join(sfs_rel).is_file());
        assert!(out2.join("System/Library/CoreServices/SystemVersion.plist").is_file());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn verifies_ipsw_integrity_and_detects_corrupted_rootfs() {
        use std::io::Write as _;
        let dir = std::env::temp_dir().join(format!("hm_ipsw_crc_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let ipsw = dir.join("test.ipsw");

        let manifest_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>ProductVersion</key><string>27.0</string>
  <key>ProductBuildVersion</key><string>24A437</string>
  <key>BuildIdentities</key><array><dict>
    <key>Manifest</key><dict>
      <key>Cryptex1,SystemOS</key><dict><key>Info</key><dict><key>Path</key><string>sys.dmg.aea</string></dict></dict>
      <key>OS</key><dict><key>Info</key><dict><key>Path</key><string>rootfs.dmg.aea</string></dict></dict>
    </dict>
  </dict></array>
</dict></plist>"#;

        {
            let f = File::create(&ipsw).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::FileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            zw.start_file("BuildManifest.plist", opts).unwrap();
            zw.write_all(manifest_xml.as_bytes()).unwrap();
            zw.start_file("sys.dmg.aea", opts).unwrap();
            zw.write_all(b"SYSTEM_OS_PAYLOAD_OK").unwrap();
            zw.start_file("rootfs.dmg.aea", opts).unwrap();
            zw.write_all(b"ROOTFS_PAYLOAD_MARKER_1234567890").unwrap();
            zw.finish().unwrap();
        }

        // Valid IPSW passes CRC32 verification
        verify_ipsw_integrity(&ipsw).expect("valid IPSW should pass integrity check");

        // Flip one byte inside rootfs.dmg.aea payload -> must fail CRC32 check
        let mut raw = std::fs::read(&ipsw).unwrap();
        let needle = b"ROOTFS_PAYLOAD_MARKER";
        let pos = raw.windows(needle.len()).position(|w| w == needle).unwrap();
        raw[pos] ^= 0xFF;
        std::fs::write(&ipsw, &raw).unwrap();

        let err = verify_ipsw_integrity(&ipsw).unwrap_err();
        assert!(
            err.contains("rootfs.dmg.aea") && err.contains("完整性校验失败"),
            "unexpected error: {err}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
