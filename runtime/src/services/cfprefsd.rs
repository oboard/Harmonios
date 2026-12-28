use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MAX_XPC_ARRAY_PREALLOC: usize = 4096;
const MAX_BATCH_ITEMS: u32 = 1024;
const MAX_BATCH_RECURSION_DEPTH: u32 = 8;
#[cfg(target_env = "ohos")]
const MAX_CACHE_ENTRIES: usize = 256;
#[cfg(not(target_env = "ohos"))]
const MAX_CACHE_ENTRIES: usize = 1024;

use super::system_service::{SystemService, XpcMessage};
use crate::darwin::Process;
use crate::xpc::{
    Value, XpcDecoder, XpcEncoder, XPC_MAGIC, XPC_TYPE_ARRAY, XPC_TYPE_BOOL, XPC_TYPE_DATA,
    XPC_TYPE_DATE, XPC_TYPE_DICTIONARY, XPC_TYPE_DOUBLE, XPC_TYPE_INT64, XPC_TYPE_NULL,
    XPC_TYPE_STRING, XPC_TYPE_UINT64, XPC_VERSION,
};

#[derive(Debug, Clone)]
struct CacheEntry {
    /// Pre-encoded binary plist payload ready to memcpy into XPC replies.
    bplist: Arc<[u8]>,
    /// Lazily populated parsed dictionary (only retained when mutated or merged
    /// with Managed Preferences) to keep read-only domains compact in RAM.
    dict: Option<Arc<plist::Dictionary>>,
    modified: Option<SystemTime>,
    len: u64,
}

fn empty_bplist() -> &'static [u8] {
    static EMPTY: OnceLock<Box<[u8]>> = OnceLock::new();
    EMPTY.get_or_init(|| {
        let mut buf = Vec::with_capacity(64);
        let _ = plist::to_writer_binary(&mut buf, &plist::Value::Dictionary(plist::Dictionary::new()));
        buf.into_boxed_slice()
    })
}

fn encode_dict_to_bplist(dict: &plist::Dictionary) -> Arc<[u8]> {
    if dict.is_empty() {
        return Arc::from(empty_bplist());
    }
    let mut buf = Vec::with_capacity(128 + dict.len() * 32);
    // Serialize directly without cloning the Dictionary via `plist::to_writer_binary`.
    if plist::to_writer_binary(&mut buf, dict).is_ok() && !buf.is_empty() {
        Arc::from(buf)
    } else {
        Arc::from(empty_bplist())
    }
}

/// Native in-process replacement for iOS `cfprefsd`
/// (`com.apple.cfprefsd.daemon`, `com.apple.cfprefsd.agent`,
/// `com.apple.cfprefsd.daemon.system`).
///
/// Serves `CFPreferences` / `NSUserDefaults` XPC operations directly from an
/// in-memory cache backed by `<ios_root>/.../Library/Preferences/*.plist`,
/// eliminating the `cfprefsd` virtual process and converting synchronous boot
/// XPC storms into microsecond memory lookups.
#[derive(Debug, Default)]
pub struct NativeCfprefsdEngine {
    /// Optional explicit root override (primarily for unit tests); when `None`,
    /// resolves dynamically from `crate::darwin::vpm_proc::ios_root()`.
    root_override: Option<PathBuf>,
    cache: RwLock<HashMap<PathBuf, CacheEntry>>,
}

impl NativeCfprefsdEngine {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_root(root: PathBuf) -> Self {
        Self {
            root_override: Some(root),
            cache: RwLock::new(HashMap::new()),
        }
    }

    fn ios_root(&self) -> Option<PathBuf> {
        if let Some(ref r) = self.root_override {
            return Some(r.clone());
        }
        let s = crate::darwin::vpm_proc::ios_root();
        let trimmed = s.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(PathBuf::from(trimmed))
        }
    }

    fn sanitize_domain(domain: &str) -> Option<&str> {
        let trimmed = domain.trim().trim_end_matches('\0');
        if trimmed.is_empty() {
            return None;
        }
        if trimmed == "kCFPreferencesAnyApplication" || trimmed == ".GlobalPreferences" {
            return Some(".GlobalPreferences");
        }
        if trimmed.contains('/') || trimmed.contains("..") || trimmed.contains('\0') {
            return None;
        }
        let stem = trimmed.strip_suffix(".plist").unwrap_or(trimmed);
        if stem.is_empty() {
            return None;
        }
        Some(stem)
    }

    fn normalize_host(host: Option<&str>) -> Option<&str> {
        let h = host.map(|s| s.trim().trim_end_matches('\0'))?;
        if h.is_empty() || h == "kCFPreferencesAnyHost" {
            return None;
        }
        Some(h)
    }

    fn is_safe_path_component(value: &str) -> bool {
        !value.is_empty() && !value.contains('/') && !value.contains("..") && !value.contains('\0')
    }

    fn find_byhost_plist(
        prefs_dir: &Path,
        clean_domain: &str,
        host: Option<&str>,
    ) -> Option<(PathBuf, std::fs::Metadata)> {
        let byhost_dir = prefs_dir.join("ByHost");
        if !byhost_dir.is_dir() {
            return None;
        }
        if let Some(h) = host {
            if h != "kCFPreferencesCurrentHost" && Self::is_safe_path_component(h) {
                let exact = byhost_dir.join(format!("{clean_domain}.{h}.plist"));
                if let Ok(meta) = std::fs::metadata(&exact) {
                    if meta.is_file() {
                        return Some((exact, meta));
                    }
                }
            }
        }
        let prefix = format!("{clean_domain}.");
        let mut matches: Vec<PathBuf> = std::fs::read_dir(&byhost_dir)
            .ok()?
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name();
                let s = name.to_str()?;
                let rest = s.strip_prefix(&prefix)?.strip_suffix(".plist")?;
                if !rest.is_empty() && !rest.contains('.') && !rest.contains('/') {
                    let path = entry.path();
                    path.is_file().then_some(path)
                } else {
                    None
                }
            })
            .collect();
        matches.sort();
        for path in matches {
            if let Ok(meta) = std::fs::metadata(&path) {
                if meta.is_file() {
                    return Some((path, meta));
                }
            }
        }
        None
    }

    fn preference_dirs(
        root: &Path,
        user: Option<&str>,
        container: Option<&str>,
    ) -> ([PathBuf; 2], usize) {
        // Explicit container path (sandboxed app or group container).
        if let Some(c) = container.map(|s| s.trim().trim_end_matches('\0')) {
            if !c.is_empty() && !c.contains("..") {
                let rel = c.trim_start_matches('/');
                let direct = root.join(rel).join("Library/Preferences");
                if rel.starts_with("var/") && !direct.is_dir() {
                    let private = root.join("private").join(rel).join("Library/Preferences");
                    return ([private, direct], 2);
                }
                return ([direct, PathBuf::new()], 1);
            }
        }

        let is_system_user = matches!(
            user.map(|s| s.trim_end_matches('\0')),
            Some("kCFPreferencesAnyUser" | "root")
        );
        let sys_dir = root.join("Library/Preferences");
        let mobile_dir = root.join("private/var/mobile/Library/Preferences");
        if is_system_user {
            ([sys_dir, mobile_dir], 2)
        } else {
            ([mobile_dir, sys_dir], 2)
        }
    }

    fn resolve_plist_path(
        root: &Path,
        domain: &str,
        user: Option<&str>,
        host: Option<&str>,
        container: Option<&str>,
        for_write: bool,
    ) -> Option<(PathBuf, Option<std::fs::Metadata>)> {
        let clean_domain = Self::sanitize_domain(domain)?;
        let (dirs_arr, dir_count) = Self::preference_dirs(root, user, container);
        let prefs_dirs = &dirs_arr[..dir_count];
        let active_host = Self::normalize_host(host);

        if let Some(h) = active_host {
            for dir in prefs_dirs {
                if let Some((byhost, meta)) = Self::find_byhost_plist(dir, clean_domain, Some(h)) {
                    return Some((byhost, Some(meta)));
                }
            }
            if for_write && h != "kCFPreferencesCurrentHost" && Self::is_safe_path_component(h) {
                return Some((
                    prefs_dirs[0]
                        .join("ByHost")
                        .join(format!("{clean_domain}.{h}.plist")),
                    None,
                ));
            }
        }

        let mut candidate = PathBuf::with_capacity(
            prefs_dirs[0].as_os_str().len() + clean_domain.len() + 8,
        );
        for dir in prefs_dirs {
            candidate.clear();
            candidate.push(dir);
            candidate.push(clean_domain);
            let mut os = candidate.into_os_string();
            os.push(".plist");
            candidate = PathBuf::from(os);
            if let Ok(meta) = std::fs::metadata(&candidate) {
                if meta.is_file() {
                    return Some((candidate, Some(meta)));
                }
            }
        }
        candidate.clear();
        candidate.push(&prefs_dirs[0]);
        candidate.push(clean_domain);
        let mut os = candidate.into_os_string();
        os.push(".plist");
        Some((PathBuf::from(os), None))
    }

    fn resolve_managed_path(
        root: &Path,
        domain: &str,
        user: Option<&str>,
    ) -> Option<(PathBuf, std::fs::Metadata)> {
        let clean_domain = Self::sanitize_domain(domain)?;
        let is_system_user = matches!(
            user.map(|s| s.trim_end_matches('\0')),
            Some("kCFPreferencesAnyUser" | "root")
        );
        let roots: [&str; 2] = if is_system_user {
            ["private/var/Managed Preferences", "Library/Managed Preferences"]
        } else {
            ["private/var/Managed Preferences", "Library/Managed Preferences"]
        };
        let mut buf = PathBuf::with_capacity(root.as_os_str().len() + clean_domain.len() + 48);
        // Fast check: if neither Managed Preferences directory exists, bail out
        // with only 2 stat calls and zero extra PathBuf allocations.
        let mut dir_exists = [false; 2];
        for (i, base) in roots.iter().enumerate() {
            buf.clear();
            buf.push(root);
            buf.push(base);
            dir_exists[i] = buf.is_dir();
        }
        if !dir_exists[0] && !dir_exists[1] {
            return None;
        }
        let mut check_dir = |base: &str, sub: Option<&str>| -> Option<(PathBuf, std::fs::Metadata)> {
            buf.clear();
            buf.push(root);
            buf.push(base);
            if let Some(s) = sub {
                buf.push(s);
            }
            buf.push(clean_domain);
            buf.as_mut_os_string().push(".plist");
            if let Ok(meta) = std::fs::metadata(&buf) {
                if meta.is_file() {
                    return Some((buf.clone(), meta));
                }
            }
            None
        };
        if is_system_user {
            for (i, base) in roots.iter().enumerate() {
                if dir_exists[i] {
                    if let Some(hit) = check_dir(base, None) {
                        return Some(hit);
                    }
                }
            }
            for (i, base) in roots.iter().enumerate() {
                if dir_exists[i] {
                    if let Some(hit) = check_dir(base, Some("mobile")) {
                        return Some(hit);
                    }
                }
            }
        } else {
            for (i, base) in roots.iter().enumerate() {
                if dir_exists[i] {
                    if let Some(hit) = check_dir(base, Some("mobile")) {
                        return Some(hit);
                    }
                }
            }
            for (i, base) in roots.iter().enumerate() {
                if dir_exists[i] {
                    if let Some(hit) = check_dir(base, None) {
                        return Some(hit);
                    }
                }
            }
        }
        None
    }

    fn read_bplist_and_dict_from_disk(
        path: &Path,
        keep_dict: bool,
    ) -> Option<(Arc<[u8]>, Option<Arc<plist::Dictionary>>)> {
        let raw = std::fs::read(path).ok()?;
        let dict = plist::from_bytes::<plist::Value>(&raw)
            .ok()
            .and_then(|v| v.into_dictionary())?;
        let bplist = if raw.starts_with(b"bplist00") {
            Arc::from(raw)
        } else {
            encode_dict_to_bplist(&dict)
        };
        let kept = keep_dict.then(|| Arc::new(dict));
        Some((bplist, kept))
    }

    fn get_or_load_bplist(
        &self,
        path: &Path,
        pre_meta: Option<std::fs::Metadata>,
    ) -> Option<Arc<[u8]>> {
        let meta = match pre_meta.or_else(|| std::fs::metadata(path).ok()) {
            Some(m) if m.is_file() => m,
            _ => {
                // Never negative-cache missing files so plists created later by
                // `vpm_seed` or other processes are picked up immediately.
                let needs_remove = {
                    let cache = self.cache.read().unwrap_or_else(|e| e.into_inner());
                    cache.contains_key(path)
                };
                if needs_remove {
                    let mut cache = self.cache.write().unwrap_or_else(|e| e.into_inner());
                    cache.remove(path);
                }
                return None;
            }
        };
        let modified = meta.modified().ok();
        let len = meta.len();

        {
            let cache = self.cache.read().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = cache.get(path) {
                if existing.modified == modified && existing.len == len {
                    return Some(Arc::clone(&existing.bplist));
                }
            }
        }

        // Perform synchronous disk read outside the global cache lock.
        let (bplist, dict) = Self::read_bplist_and_dict_from_disk(path, false)?;
        let mut cache = self.cache.write().unwrap_or_else(|e| e.into_inner());
        if cache.len() >= MAX_CACHE_ENTRIES && !cache.contains_key(path) {
            cache.clear();
        }
        cache.insert(
            path.to_path_buf(),
            CacheEntry {
                bplist: Arc::clone(&bplist),
                dict,
                modified,
                len,
            },
        );
        Some(bplist)
    }

    fn get_or_load_dict(
        &self,
        path: &Path,
        pre_meta: Option<std::fs::Metadata>,
    ) -> Arc<plist::Dictionary> {
        let meta = match pre_meta.or_else(|| std::fs::metadata(path).ok()) {
            Some(m) if m.is_file() => m,
            _ => {
                let needs_remove = {
                    let cache = self.cache.read().unwrap_or_else(|e| e.into_inner());
                    cache.contains_key(path)
                };
                if needs_remove {
                    let mut cache = self.cache.write().unwrap_or_else(|e| e.into_inner());
                    cache.remove(path);
                }
                return Arc::new(plist::Dictionary::new());
            }
        };
        let modified = meta.modified().ok();
        let len = meta.len();

        {
            let cache = self.cache.read().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = cache.get(path) {
                if existing.modified == modified && existing.len == len {
                    if let Some(ref d) = existing.dict {
                        return Arc::clone(d);
                    }
                    // Decode from cached bplist in memory without re-reading disk.
                    if let Ok(plist::Value::Dictionary(d)) =
                        plist::from_bytes::<plist::Value>(&existing.bplist)
                    {
                        return Arc::new(d);
                    }
                }
            }
        }

        let Some((bplist, Some(loaded))) = Self::read_bplist_and_dict_from_disk(path, true) else {
            return Arc::new(plist::Dictionary::new());
        };
        let mut cache = self.cache.write().unwrap_or_else(|e| e.into_inner());
        if cache.len() >= MAX_CACHE_ENTRIES && !cache.contains_key(path) {
            cache.clear();
        }
        cache.insert(
            path.to_path_buf(),
            CacheEntry {
                bplist,
                dict: Some(Arc::clone(&loaded)),
                modified,
                len,
            },
        );
        loaded
    }

    fn load_read_bplist(
        &self,
        root: &Path,
        domain: &str,
        user: Option<&str>,
        host: Option<&str>,
        container: Option<&str>,
        is_managed: bool,
        base_override: Option<(Arc<[u8]>, Arc<plist::Dictionary>)>,
    ) -> Option<Arc<[u8]>> {
        if is_managed {
            return Self::resolve_managed_path(root, domain, user)
                .and_then(|(p, meta)| self.get_or_load_bplist(&p, Some(meta)));
        }

        let active_host = Self::normalize_host(host);
        let allow_managed_overlay = container.is_none()
            && matches!(active_host, None | Some("kCFPreferencesCurrentHost"));
        let managed_hit = if allow_managed_overlay {
            Self::resolve_managed_path(root, domain, user)
        } else {
            None
        };

        // Fast path (99.9% of reads): no managed overlay -> return pre-encoded bplist directly!
        if managed_hit.is_none() {
            if let Some((bplist, _)) = base_override {
                return Some(bplist);
            }
            let (path, meta) =
                Self::resolve_plist_path(root, domain, user, host, container, false)?;
            return self.get_or_load_bplist(&path, meta);
        }

        let (managed_path, managed_meta) = managed_hit.unwrap();
        let managed = self.get_or_load_dict(&managed_path, Some(managed_meta));
        let base = match base_override {
            Some((_, d)) => d,
            None => Self::resolve_plist_path(root, domain, user, host, container, false)
                .map(|(p, meta)| self.get_or_load_dict(&p, meta))
                .unwrap_or_else(|| Arc::new(plist::Dictionary::new())),
        };
        if managed.is_empty() {
            return Some(encode_dict_to_bplist(&base));
        }
        if base.is_empty() {
            return Some(encode_dict_to_bplist(&managed));
        }
        let mut merged = (*base).clone();
        for (k, v) in managed.iter() {
            merged.insert(k.clone(), v.clone());
        }
        Some(encode_dict_to_bplist(&merged))
    }

    fn persist_bplist(path: &Path, bplist: &[u8]) -> Option<(Option<SystemTime>, u64)> {
        static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
        if let Some(parent) = path.parent() {
            if !parent.exists() {
                let _ = std::fs::create_dir_all(parent);
            }
        }
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = path.with_extension(format!("plist.{seq}.tmp"));
        if std::fs::write(&tmp, bplist).is_ok() {
            if std::fs::rename(&tmp, path).is_ok() {
                if let Ok(meta) = std::fs::metadata(path) {
                    return Some((meta.modified().ok(), meta.len()));
                }
            } else {
                let _ = std::fs::remove_file(&tmp);
            }
        } else {
            let _ = std::fs::remove_file(&tmp);
        }
        None
    }

    fn xpc_to_plist(value: Value<'_>, depth: u32) -> Option<plist::Value> {
        if depth > 16 {
            return None;
        }
        match value.kind {
            XPC_TYPE_NULL => None,
            XPC_TYPE_BOOL => XpcDecoder::bool_val(value).map(plist::Value::Boolean),
            XPC_TYPE_INT64 => XpcDecoder::int64(value).map(|v| plist::Value::Integer(v.into())),
            XPC_TYPE_UINT64 => XpcDecoder::uint64(value).map(|v| plist::Value::Integer(v.into())),
            XPC_TYPE_DOUBLE => XpcDecoder::double(value).map(plist::Value::Real),
            XPC_TYPE_STRING => XpcDecoder::string(value)
                .map(|s| plist::Value::String(s.trim_end_matches('\0').to_string())),
            XPC_TYPE_DATA => XpcDecoder::data(value).map(|d| plist::Value::Data(d.to_vec())),
            XPC_TYPE_DATE => {
                let nanos = XpcDecoder::date(value)?;
                let st = if nanos >= 0 {
                    UNIX_EPOCH + Duration::from_nanos(nanos as u64)
                } else {
                    UNIX_EPOCH
                };
                Some(plist::Value::Date(plist::Date::from(st)))
            }
            XPC_TYPE_ARRAY => {
                let mut arr =
                    Vec::with_capacity((value.count as usize).min(MAX_XPC_ARRAY_PREALLOC));
                let mut cursor = 0usize;
                let mut budget = 1024u32;
                for _ in 0..value.count {
                    let elem = XpcDecoder::parse_value(value.body, &mut cursor, depth + 1, &mut budget)?;
                    if let Some(pv) = Self::xpc_to_plist(elem, depth + 1) {
                        arr.push(pv);
                    }
                }
                Some(plist::Value::Array(arr))
            }
            XPC_TYPE_DICTIONARY => {
                let mut dict = plist::Dictionary::new();
                let mut cursor = 0usize;
                let mut budget = 1024u32;
                for _ in 0..value.count {
                    let key_bytes = XpcDecoder::key(value.body, &mut cursor)?;
                    let val = XpcDecoder::parse_value(value.body, &mut cursor, depth + 1, &mut budget)?;
                    let key = String::from_utf8_lossy(key_bytes).into_owned();
                    if let Some(pv) = Self::xpc_to_plist(val, depth + 1) {
                        dict.insert(key, pv);
                    }
                }
                Some(plist::Value::Dictionary(dict))
            }
            _ => None,
        }
    }

    fn push_u32(out: &mut Vec<u8>, v: u32) {
        out.extend_from_slice(&v.to_le_bytes());
    }

    fn push_u64(out: &mut Vec<u8>, v: u64) {
        out.extend_from_slice(&v.to_le_bytes());
    }

    fn push_key(out: &mut Vec<u8>, key: &[u8]) {
        out.extend_from_slice(key);
        out.push(0);
        while !out.len().is_multiple_of(4) {
            out.push(0);
        }
    }

    fn encode_plist_value(out: &mut Vec<u8>, value: &plist::Value, depth: usize) {
        if depth > 16 {
            Self::push_u32(out, XPC_TYPE_NULL);
            return;
        }
        match value {
            plist::Value::Boolean(b) => {
                Self::push_u32(out, XPC_TYPE_BOOL);
                Self::push_u32(out, u32::from(*b));
            }
            plist::Value::Integer(i) => {
                if let Some(signed) = i.as_signed() {
                    Self::push_u32(out, XPC_TYPE_INT64);
                    Self::push_u64(out, signed as u64);
                } else if let Some(unsigned) = i.as_unsigned() {
                    Self::push_u32(out, XPC_TYPE_UINT64);
                    Self::push_u64(out, unsigned);
                } else {
                    Self::push_u32(out, XPC_TYPE_INT64);
                    Self::push_u64(out, 0);
                }
            }
            plist::Value::Real(f) => {
                Self::push_u32(out, XPC_TYPE_DOUBLE);
                Self::push_u64(out, f.to_bits());
            }
            plist::Value::String(s) => {
                let bytes = s.as_bytes();
                let len_with_nul = bytes.len() + 1;
                Self::push_u32(out, XPC_TYPE_STRING);
                Self::push_u32(out, len_with_nul as u32);
                out.extend_from_slice(bytes);
                out.push(0);
                while out.len() % 4 != 0 {
                    out.push(0);
                }
            }
            plist::Value::Data(d) => {
                Self::push_u32(out, XPC_TYPE_DATA);
                Self::push_u32(out, d.len() as u32);
                out.extend_from_slice(d);
                while out.len() % 4 != 0 {
                    out.push(0);
                }
            }
            plist::Value::Date(d) => {
                let st: SystemTime = (*d).into();
                let nanos = st
                    .duration_since(UNIX_EPOCH)
                    .map(|dur| dur.as_nanos() as i64)
                    .unwrap_or(0);
                Self::push_u32(out, XPC_TYPE_DATE);
                Self::push_u64(out, nanos as u64);
            }
            plist::Value::Array(arr) => {
                Self::push_u32(out, XPC_TYPE_ARRAY);
                let len_pos = out.len();
                Self::push_u32(out, 0);
                let content_start = out.len();
                Self::push_u32(out, arr.len() as u32);
                for elem in arr {
                    Self::encode_plist_value(out, elem, depth + 1);
                }
                let body_len = (out.len() - content_start) as u32;
                out[len_pos..len_pos + 4].copy_from_slice(&body_len.to_le_bytes());
            }
            plist::Value::Dictionary(dict) => {
                Self::encode_plist_dict(out, dict, depth + 1);
            }
            plist::Value::Uid(uid) => {
                Self::push_u32(out, XPC_TYPE_UINT64);
                Self::push_u64(out, uid.get());
            }
            _ => {
                Self::push_u32(out, XPC_TYPE_NULL);
            }
        }
    }

    fn encode_plist_dict(out: &mut Vec<u8>, dict: &plist::Dictionary, depth: usize) {
        Self::push_u32(out, XPC_TYPE_DICTIONARY);
        let len_pos = out.len();
        Self::push_u32(out, 0);
        let content_start = out.len();
        Self::push_u32(out, dict.len() as u32);
        for (k, v) in dict {
            Self::push_key(out, k.as_bytes());
            Self::encode_plist_value(out, v, depth);
        }
        let body_len = (out.len() - content_start) as u32;
        out[len_pos..len_pos + 4].copy_from_slice(&body_len.to_le_bytes());
    }

    fn encode_empty_xpc_dict(out: &mut Vec<u8>) {
        Self::push_u32(out, XPC_TYPE_DICTIONARY);
        Self::push_u32(out, 4); // body length = count field (4 bytes)
        Self::push_u32(out, 0); // entry count = 0
    }

    fn encode_read_reply_bplist(out: &mut Vec<u8>, bplist: &[u8]) {
        out.reserve(56 + bplist.len());
        Self::push_u32(out, XPC_TYPE_DICTIONARY);
        let len_pos = out.len();
        Self::push_u32(out, 0);
        let content_start = out.len();
        if bplist.is_empty() {
            Self::push_u32(out, 0);
        } else {
            Self::push_u32(out, 1); // 1 entry: CFPreferencesPropertyList (binary plist)
            Self::push_key(out, b"CFPreferencesPropertyList");
            Self::push_u32(out, XPC_TYPE_DATA);
            Self::push_u32(out, bplist.len() as u32);
            out.extend_from_slice(bplist);
            while !out.len().is_multiple_of(4) {
                out.push(0);
            }
        }
        let body_len = (out.len() - content_start) as u32;
        out[len_pos..len_pos + 4].copy_from_slice(&body_len.to_le_bytes());
    }

    fn parse_mutations_from_fields(
        single_key: Option<&str>,
        single_val: Option<Value<'_>>,
        keys_val: Option<Value<'_>>,
        vals_val: Option<Value<'_>>,
    ) -> Vec<(String, Option<plist::Value>)> {
        let mut mutations = Vec::new();

        // Single key/value write (`CFPreferencesKey` + optional `CFPreferencesValue`).
        if let (Some(key_str), Some(val)) = (single_key, single_val) {
            let key_owned = key_str.trim_end_matches('\0').to_string();
            if val.kind == XPC_TYPE_NULL {
                mutations.push((key_owned, None));
            } else if let Some(pv) = Self::xpc_to_plist(val, 0) {
                mutations.push((key_owned, Some(pv)));
            }
        }

        // Multi-key write (`CFPreferencesKeys` + `CFPreferencesValues`).
        if let (Some(keys_val), Some(vals_val)) = (keys_val, vals_val) {
            if keys_val.kind == XPC_TYPE_ARRAY && vals_val.kind == XPC_TYPE_ARRAY {
                let n = keys_val.count.min(vals_val.count).min(MAX_BATCH_ITEMS);
                mutations.reserve(n as usize);
                let mut kc = 0usize;
                let mut vc = 0usize;
                let mut kb = 512u32;
                let mut vb = 1024u32;
                for _ in 0..n {
                    let Some(k_item) = XpcDecoder::parse_value(keys_val.body, &mut kc, 0, &mut kb)
                    else {
                        break;
                    };
                    let Some(v_item) = XpcDecoder::parse_value(vals_val.body, &mut vc, 0, &mut vb)
                    else {
                        break;
                    };
                    if let Some(ks) = XpcDecoder::string(k_item) {
                        let key_str = ks.trim_end_matches('\0').to_string();
                        if v_item.kind == XPC_TYPE_NULL {
                            mutations.push((key_str, None));
                        } else if let Some(pv) = Self::xpc_to_plist(v_item, 0) {
                            mutations.push((key_str, Some(pv)));
                        }
                    }
                }
            }
        }

        mutations
    }

    fn apply_mutations(
        &self,
        mutations: Vec<(String, Option<plist::Value>)>,
        path: &Path,
        pre_meta: Option<std::fs::Metadata>,
    ) -> Option<(Arc<[u8]>, Arc<plist::Dictionary>)> {
        if mutations.is_empty() {
            return None;
        }
        let existed_on_disk = pre_meta.is_some();
        // Load base dictionary outside the global lock on cache miss.
        let base = self.get_or_load_dict(path, pre_meta);
        let (snapshot_bplist, snapshot_dict, changed) = {
            let mut cache = self.cache.write().unwrap_or_else(|e| e.into_inner());
            let entry = cache
                .entry(path.to_path_buf())
                .or_insert_with(|| CacheEntry {
                    bplist: encode_dict_to_bplist(&base),
                    dict: Some(Arc::clone(&base)),
                    modified: None,
                    len: 0,
                });
            let dict_arc = entry.dict.get_or_insert_with(|| Arc::clone(&base));
            let mut changed = !existed_on_disk;
            for (k, v) in &mutations {
                match v {
                    Some(pv) => {
                        if dict_arc.get(k) != Some(pv) {
                            changed = true;
                            break;
                        }
                    }
                    None => {
                        if dict_arc.contains_key(k) {
                            changed = true;
                            break;
                        }
                    }
                }
            }
            if changed {
                let dict = Arc::make_mut(dict_arc);
                for (k, v) in mutations {
                    match v {
                        Some(pv) => {
                            dict.insert(k, pv);
                        }
                        None => {
                            dict.remove(&k);
                        }
                    }
                }
                entry.bplist = encode_dict_to_bplist(dict);
            }
            (
                Arc::clone(&entry.bplist),
                Arc::clone(entry.dict.as_ref().unwrap()),
                changed,
            )
        };
        // Persist serialized plist to disk outside the global lock only when content changed.
        if changed {
            if let Some((modified, len)) = Self::persist_bplist(path, &snapshot_bplist) {
                let mut cache = self.cache.write().unwrap_or_else(|e| e.into_inner());
                if let Some(entry) = cache.get_mut(path) {
                    if Arc::ptr_eq(&entry.bplist, &snapshot_bplist) {
                        entry.modified = modified;
                        entry.len = len;
                    }
                }
            }
        }
        Some((snapshot_bplist, snapshot_dict))
    }

    fn execute_single_op(&self, root_dir: Option<&Path>, req: Value<'_>, out: &mut Vec<u8>, depth: u32) {
        if depth > MAX_BATCH_RECURSION_DEPTH {
            Self::encode_empty_xpc_dict(out);
            return;
        }
        if req.kind == XPC_TYPE_NULL {
            Self::push_u32(out, XPC_TYPE_NULL);
            return;
        }
        if req.kind != XPC_TYPE_DICTIONARY {
            Self::encode_empty_xpc_dict(out);
            return;
        }

        // Single-pass extraction of all CFPreferences fields.
        let mut op: u64 = 0;
        let mut domain: Option<&str> = None;
        let mut user: Option<&str> = None;
        let mut host: Option<&str> = None;
        let mut container: Option<&str> = None;
        let mut is_managed = false;
        let mut single_key: Option<&str> = None;
        let mut single_val: Option<Value<'_>> = None;
        let mut keys_val: Option<Value<'_>> = None;
        let mut vals_val: Option<Value<'_>> = None;
        let mut batch_val: Option<Value<'_>> = None;

        XpcDecoder::dictionary_for_each(req, |k, v| match k {
            b"CFPreferencesOperation" => {
                if let Some(n) = XpcDecoder::integer(v) {
                    op = n;
                }
            }
            b"CFPreferencesDomain" => domain = XpcDecoder::string(v),
            b"CFPreferencesUser" => user = XpcDecoder::string(v),
            b"CFPreferencesHostName" => host = XpcDecoder::string(v),
            b"CFPreferencesContainer" => container = XpcDecoder::string(v),
            b"CFPreferencesIsManaged" => {
                if let Some(b) = XpcDecoder::bool_val(v) {
                    is_managed = b;
                }
            }
            b"CFPreferencesKey" => single_key = XpcDecoder::string(v),
            b"CFPreferencesValue" => single_val = Some(v),
            b"CFPreferencesKeys" => keys_val = Some(v),
            b"CFPreferencesValues" => vals_val = Some(v),
            b"CFPreferencesMessages" => batch_val = Some(v),
            _ => {}
        });

        let has_mutation_fields =
            (single_key.is_some() && single_val.is_some()) || (keys_val.is_some() && vals_val.is_some());

        match op {
            1 | 7 => {
                if let (Some(root), Some(d)) = (root_dir, domain) {
                    let mutated = if !is_managed && has_mutation_fields {
                        let mutations = Self::parse_mutations_from_fields(
                            single_key, single_val, keys_val, vals_val,
                        );
                        if !mutations.is_empty() {
                            Self::resolve_plist_path(root, d, user, host, container, true)
                                .and_then(|(p, meta)| self.apply_mutations(mutations, &p, meta))
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                    if let Some(bplist) =
                        self.load_read_bplist(root, d, user, host, container, is_managed, mutated)
                    {
                        Self::encode_read_reply_bplist(out, &bplist);
                    } else {
                        Self::encode_read_reply_bplist(out, empty_bplist());
                    }
                } else {
                    Self::encode_read_reply_bplist(out, empty_bplist());
                }
            }
            2 => {
                if has_mutation_fields {
                    if let (Some(root), Some(d)) = (root_dir, domain) {
                        let mutations = Self::parse_mutations_from_fields(
                            single_key, single_val, keys_val, vals_val,
                        );
                        if !mutations.is_empty() {
                            if let Some((path, meta)) =
                                Self::resolve_plist_path(root, d, user, host, container, true)
                            {
                                let _ = self.apply_mutations(mutations, &path, meta);
                            }
                        }
                    }
                }
                Self::encode_empty_xpc_dict(out);
            }
            4 => {
                // List domains in mobile Preferences directory.
                let mut domains: Vec<String> = Vec::new();
                if let Some(root) = root_dir {
                    let prefs_dir = root.join("private/var/mobile/Library/Preferences");
                    if let Ok(rd) = std::fs::read_dir(prefs_dir) {
                        for entry in rd.flatten() {
                            let name = entry.file_name();
                            let s = name.to_string_lossy();
                            if let Some(stem) = s.strip_suffix(".plist") {
                                domains.push(stem.to_string());
                            }
                        }
                    }
                }
                Self::push_u32(out, XPC_TYPE_DICTIONARY);
                let len_pos = out.len();
                Self::push_u32(out, 0);
                let content_start = out.len();
                Self::push_u32(out, 1);
                Self::push_key(out, b"CFPreferencesDomainList");
                let plist_arr = plist::Value::Array(
                    domains.into_iter().map(plist::Value::String).collect(),
                );
                Self::encode_plist_value(out, &plist_arr, 1);
                let body_len = (out.len() - content_start) as u32;
                out[len_pos..len_pos + 4].copy_from_slice(&body_len.to_le_bytes());
            }
            5 => {
                // Batch of sub-requests in `CFPreferencesMessages`.
                if depth < MAX_BATCH_RECURSION_DEPTH {
                    if let Some(batch) = batch_val {
                        if batch.kind == XPC_TYPE_ARRAY {
                            let count = batch.count.min(MAX_BATCH_ITEMS);
                            out.reserve(64 + (count as usize) * 256);
                            Self::push_u32(out, XPC_TYPE_DICTIONARY);
                            let outer_len_pos = out.len();
                            Self::push_u32(out, 0);
                            let outer_start = out.len();
                            Self::push_u32(out, 1);
                            Self::push_key(out, b"CFPreferencesMessages");

                            Self::push_u32(out, XPC_TYPE_ARRAY);
                            let arr_len_pos = out.len();
                            Self::push_u32(out, 0);
                            let arr_start = out.len();
                            Self::push_u32(out, count);

                            let mut cursor = 0usize;
                            for _ in 0..count {
                                if let Some(sub) =
                                    XpcDecoder::parse_value_shallow(batch.body, &mut cursor)
                                {
                                    self.execute_single_op(root_dir, sub, out, depth + 1);
                                } else {
                                    Self::push_u32(out, XPC_TYPE_NULL);
                                }
                            }
                            let arr_len = (out.len() - arr_start) as u32;
                            out[arr_len_pos..arr_len_pos + 4]
                                .copy_from_slice(&arr_len.to_le_bytes());
                            let outer_len = (out.len() - outer_start) as u32;
                            out[outer_len_pos..outer_len_pos + 4]
                                .copy_from_slice(&outer_len.to_le_bytes());
                            return;
                        }
                    }
                }
                Self::encode_empty_xpc_dict(out);
            }
            _ => {
                Self::encode_empty_xpc_dict(out);
            }
        }
    }

    /// Handle an XPC message sent to `cfprefsd`. Returns a full Mach+XPC reply
    /// buffer when `reply_port != 0`.
    pub fn handle_message(&self, payload: Option<&[u8]>, reply_port: u32) -> Option<Vec<u8>> {
        let root = payload.and_then(XpcDecoder::parse_root);
        let root_dir = self.ios_root();
        if reply_port == 0 {
            // Even fire-and-forget writes should be applied to the cache/disk.
            if let Some(r) = root {
                let mut discard = Vec::new();
                self.execute_single_op(root_dir.as_deref(), r, &mut discard, 0);
            }
            return None;
        }

        let mut msg = Vec::with_capacity(256);
        // 24-byte Mach header (simple reply, local = MOVE_SEND_ONCE = 0x12).
        Self::push_u32(&mut msg, 0x1200);
        Self::push_u32(&mut msg, 0); // patched with final length below
        Self::push_u32(&mut msg, 0); // remote_port
        Self::push_u32(&mut msg, reply_port); // local_port
        Self::push_u32(&mut msg, 0); // voucher_port
        Self::push_u32(&mut msg, 0x2000_0000); // XPC reply msg_id
        // XPC envelope
        Self::push_u32(&mut msg, XPC_MAGIC);
        Self::push_u32(&mut msg, XPC_VERSION);

        if let Some(r) = root {
            self.execute_single_op(root_dir.as_deref(), r, &mut msg, 0);
        } else {
            Self::encode_empty_xpc_dict(&mut msg);
        }

        let total_len = msg.len() as u32;
        msg[4..8].copy_from_slice(&total_len.to_le_bytes());
        Some(msg)
    }
}

#[derive(Debug, Default)]
pub struct CfprefsdService;

impl CfprefsdService {
    /// Validate and parse a CFPreferences read request or batch.
    pub fn parse_read_request(bytes: &[u8]) -> Option<u32> {
        let root = XpcDecoder::parse_root(bytes)?;
        let operation =
            XpcDecoder::integer(XpcDecoder::dictionary_get(root, b"CFPreferencesOperation")?)?;
        if operation == 1 || operation == 7 {
            return (XpcDecoder::dictionary_get(root, b"CFPreferencesDomain")?.kind
                == XPC_TYPE_STRING)
                .then_some(1);
        }
        if operation != 5 || root.count != 2 {
            return None;
        }
        let batch = XpcDecoder::dictionary_get(root, b"CFPreferencesMessages")?;
        if batch.kind != XPC_TYPE_ARRAY || batch.count == 0 || batch.count > 32 {
            return None;
        }
        let mut inner = 0;
        let mut budget = 256;
        let mut reads = 0;
        for _ in 0..batch.count {
            let request = XpcDecoder::parse_value(batch.body, &mut inner, 0, &mut budget)?;
            if request.kind == XPC_TYPE_NULL {
                continue;
            }
            let op = XpcDecoder::integer(XpcDecoder::dictionary_get(
                request,
                b"CFPreferencesOperation",
            )?)?;
            if op != 1 && op != 7 {
                return None;
            }
            if XpcDecoder::dictionary_get(request, b"CFPreferencesDomain")?.kind != XPC_TYPE_STRING
            {
                return None;
            }
            reads += 1;
        }
        (reads != 0).then_some(reads)
    }
}

impl SystemService for CfprefsdService {
    fn name(&self) -> &'static str {
        "com.apple.cfprefsd.daemon"
    }

    fn can_handle_xpc(
        &self,
        payload: &[u8],
        remote_dest: u32,
        _process: &Process,
        connections: &[u32],
    ) -> bool {
        connections.contains(&remote_dest) && Self::parse_read_request(payload).is_some()
    }

    fn handle_xpc(
        &self,
        _payload: &[u8],
        reply_port: u32,
        _remote_dest: u32,
        _process: &Process,
        reply_buf: &mut [u8],
    ) -> Option<usize> {
        Some(XpcEncoder::build_preferences_unavailable_reply(
            reply_buf, reply_port,
        ))
    }

    fn handle(&self, _request: &XpcMessage) -> Option<XpcMessage> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::xpc::XpcReplyBuilder;

    #[test]
    fn write_and_read_roundtrip_persists_plist() {
        let dir = std::env::temp_dir().join(format!(
            "harmonios_cfprefsd_test_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let engine = NativeCfprefsdEngine::with_root(dir.clone());

        // 1. Write key via op=2
        let mut wbuf = [0u8; 512];
        let mut wb = XpcReplyBuilder::new_simple(&mut wbuf, 0x103).unwrap();
        wb.put_int64(b"CFPreferencesOperation", 2).unwrap();
        wb.put_string(b"CFPreferencesDomain", b"com.apple.springboard")
            .unwrap();
        wb.put_string(b"CFPreferencesKey", b"SBShowBatteryPercentage")
            .unwrap();
        wb.put_bool(b"CFPreferencesValue", true).unwrap();
        let wlen = wb.finish().unwrap();
        assert!(engine
            .handle_message(Some(&wbuf[24..wlen]), 0x103)
            .is_some());

        // 2. Read back via op=1 using a fresh engine (verifying disk persistence)
        let engine2 = NativeCfprefsdEngine::with_root(dir.clone());
        let mut rbuf = [0u8; 512];
        let mut rb = XpcReplyBuilder::new_simple(&mut rbuf, 0x103).unwrap();
        rb.put_int64(b"CFPreferencesOperation", 1).unwrap();
        rb.put_string(b"CFPreferencesDomain", b"com.apple.springboard")
            .unwrap();
        let rlen = rb.finish().unwrap();
        let reply = engine2
            .handle_message(Some(&rbuf[24..rlen]), 0x103)
            .expect("read reply");
        let root = XpcDecoder::parse_root(&reply[24..]).expect("xpc root");
        let bplist = XpcDecoder::data(
            XpcDecoder::dictionary_get(root, b"CFPreferencesPropertyList").unwrap(),
        )
        .unwrap();
        let values = plist::from_bytes::<plist::Value>(bplist)
            .unwrap()
            .into_dictionary()
            .unwrap();
        assert_eq!(
            values.get("SBShowBatteryPercentage").and_then(|v| v.as_boolean()),
            Some(true)
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn huge_xpc_array_count_does_not_oom() {
        let malformed = Value {
            kind: XPC_TYPE_ARRAY,
            count: u32::MAX,
            body: &[],
        };
        assert!(NativeCfprefsdEngine::xpc_to_plist(malformed, 0).is_none());
    }

    #[test]
    fn deeply_nested_op5_batch_is_bounded() {
        let engine = NativeCfprefsdEngine::new();
        // Build a nested op=5 batch deeper than MAX_BATCH_RECURSION_DEPTH.
        let mut inner = Vec::new();
        NativeCfprefsdEngine::encode_empty_xpc_dict(&mut inner);
        for _ in 0..12 {
            let mut next = Vec::new();
            NativeCfprefsdEngine::push_u32(&mut next, XPC_TYPE_DICTIONARY);
            let outer_len_pos = next.len();
            NativeCfprefsdEngine::push_u32(&mut next, 0);
            let outer_start = next.len();
            NativeCfprefsdEngine::push_u32(&mut next, 2);

            NativeCfprefsdEngine::push_key(&mut next, b"CFPreferencesOperation");
            NativeCfprefsdEngine::push_u32(&mut next, XPC_TYPE_INT64);
            NativeCfprefsdEngine::push_u64(&mut next, 5);

            NativeCfprefsdEngine::push_key(&mut next, b"CFPreferencesMessages");
            NativeCfprefsdEngine::push_u32(&mut next, XPC_TYPE_ARRAY);
            let arr_len_pos = next.len();
            NativeCfprefsdEngine::push_u32(&mut next, 0);
            let arr_start = next.len();
            NativeCfprefsdEngine::push_u32(&mut next, 1);
            next.extend_from_slice(&inner);
            let arr_len = (next.len() - arr_start) as u32;
            next[arr_len_pos..arr_len_pos + 4].copy_from_slice(&arr_len.to_le_bytes());

            let outer_len = (next.len() - outer_start) as u32;
            next[outer_len_pos..outer_len_pos + 4].copy_from_slice(&outer_len.to_le_bytes());
            inner = next;
        }
        let mut payload = Vec::new();
        NativeCfprefsdEngine::push_u32(&mut payload, XPC_MAGIC);
        NativeCfprefsdEngine::push_u32(&mut payload, XPC_VERSION);
        payload.extend_from_slice(&inner);

        let reply = engine
            .handle_message(Some(&payload), 0x103)
            .expect("bounded batch reply");
        assert!(XpcDecoder::parse_root(&reply[24..]).is_some());
    }

    fn temp_root(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "harmonios_cfprefsd_{tag}_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
    }

    fn read_domain_values(
        engine: &NativeCfprefsdEngine,
        domain: &[u8],
        user: Option<&[u8]>,
        host: Option<&[u8]>,
        container: Option<&[u8]>,
        is_managed: bool,
    ) -> Vec<u8> {
        let mut rbuf = [0u8; 512];
        let mut rb = XpcReplyBuilder::new_simple(&mut rbuf, 0x103).unwrap();
        rb.put_int64(b"CFPreferencesOperation", 1).unwrap();
        rb.put_string(b"CFPreferencesDomain", domain).unwrap();
        if let Some(u) = user {
            rb.put_string(b"CFPreferencesUser", u).unwrap();
        }
        if let Some(h) = host {
            rb.put_string(b"CFPreferencesHostName", h).unwrap();
        }
        if let Some(c) = container {
            rb.put_string(b"CFPreferencesContainer", c).unwrap();
        }
        if is_managed {
            rb.put_bool(b"CFPreferencesIsManaged", true).unwrap();
        }
        let rlen = rb.finish().unwrap();
        engine
            .handle_message(Some(&rbuf[24..rlen]), 0x103)
            .expect("read reply")
    }

    #[test]
    fn missing_purplebuddy_is_not_negative_cached_and_reloads_on_update() {
        let dir = temp_root("purplebuddy_reload");
        let engine = NativeCfprefsdEngine::with_root(dir.clone());

        // 1. Read before `vpm_seed` writes `com.apple.purplebuddy.plist` -> empty dict.
        let reply1 = read_domain_values(
            &engine,
            b"com.apple.purplebuddy",
            Some(b"kCFPreferencesCurrentUser"),
            Some(b"kCFPreferencesAnyHost"),
            None,
            false,
        );
        let root1 = XpcDecoder::parse_root(&reply1[24..]).unwrap();
        let b1 = XpcDecoder::data(
            XpcDecoder::dictionary_get(root1, b"CFPreferencesPropertyList").unwrap(),
        )
        .unwrap();
        let vals1 = plist::from_bytes::<plist::Value>(b1)
            .unwrap()
            .into_dictionary()
            .unwrap();
        assert_eq!(vals1.len(), 0);

        // 2. Write `SetupDone = true` externally (simulating `vpm_seed`).
        let prefs_dir = dir.join("private/var/mobile/Library/Preferences");
        std::fs::create_dir_all(&prefs_dir).unwrap();
        let buddy_path = prefs_dir.join("com.apple.purplebuddy.plist");
        let mut buddy = plist::Dictionary::new();
        buddy.insert("SetupDone".into(), plist::Value::Boolean(true));
        plist::Value::Dictionary(buddy)
            .to_file_binary(&buddy_path)
            .unwrap();

        // 3. Same engine must pick up `SetupDone = true` immediately (even with AnyUser).
        let reply2 = read_domain_values(
            &engine,
            b"com.apple.purplebuddy",
            Some(b"kCFPreferencesAnyUser"),
            Some(b"kCFPreferencesCurrentHost"),
            None,
            false,
        );
        let root2 = XpcDecoder::parse_root(&reply2[24..]).unwrap();
        let b2 = XpcDecoder::data(
            XpcDecoder::dictionary_get(root2, b"CFPreferencesPropertyList").unwrap(),
        )
        .unwrap();
        let vals2 = plist::from_bytes::<plist::Value>(b2)
            .unwrap()
            .into_dictionary()
            .unwrap();
        assert_eq!(vals2.get("SetupDone").and_then(|v| v.as_boolean()), Some(true));

        // 4. External update adding a new key must also invalidate cache.
        let mut buddy2 = plist::Dictionary::new();
        buddy2.insert("SetupDone".into(), plist::Value::Boolean(true));
        buddy2.insert("Language".into(), plist::Value::String("zh-Hans-CN".into()));
        plist::Value::Dictionary(buddy2)
            .to_file_binary(&buddy_path)
            .unwrap();
        let reply3 = read_domain_values(
            &engine,
            b"com.apple.purplebuddy.plist",
            None,
            None,
            None,
            false,
        );
        let root3 = XpcDecoder::parse_root(&reply3[24..]).unwrap();
        let b3 = XpcDecoder::data(
            XpcDecoder::dictionary_get(root3, b"CFPreferencesPropertyList").unwrap(),
        )
        .unwrap();
        let vals3 = plist::from_bytes::<plist::Value>(b3)
            .unwrap()
            .into_dictionary()
            .unwrap();
        assert_eq!(vals3.get("Language").and_then(|v| v.as_string()), Some("zh-Hans-CN"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn byhost_lookup_matches_exact_and_current_host_without_subdomain_collision() {
        let dir = temp_root("byhost");
        let engine = NativeCfprefsdEngine::with_root(dir.clone());
        let byhost_dir = dir.join("private/var/mobile/Library/Preferences/ByHost");
        std::fs::create_dir_all(&byhost_dir).unwrap();

        // Create a decoy subdomain ByHost file that must NOT match `com.apple.foo`.
        let mut decoy = plist::Dictionary::new();
        decoy.insert("Wrong".into(), plist::Value::Boolean(true));
        plist::Value::Dictionary(decoy)
            .to_file_binary(byhost_dir.join("com.apple.foo.bar.ABCD1234.plist"))
            .unwrap();

        // Create the real `com.apple.foo` ByHost plist.
        let mut real = plist::Dictionary::new();
        real.insert("HostValue".into(), plist::Value::Integer(42.into()));
        plist::Value::Dictionary(real)
            .to_file_binary(byhost_dir.join("com.apple.foo.HOSTUUID1.plist"))
            .unwrap();

        // kCFPreferencesCurrentHost should resolve `com.apple.foo.HOSTUUID1.plist`.
        let reply = read_domain_values(
            &engine,
            b"com.apple.foo",
            None,
            Some(b"kCFPreferencesCurrentHost"),
            None,
            false,
        );
        let root = XpcDecoder::parse_root(&reply[24..]).unwrap();
        let b = XpcDecoder::data(
            XpcDecoder::dictionary_get(root, b"CFPreferencesPropertyList").unwrap(),
        )
        .unwrap();
        let vals = plist::from_bytes::<plist::Value>(b)
            .unwrap()
            .into_dictionary()
            .unwrap();
        assert_eq!(vals.get("HostValue").and_then(|v| v.as_signed_integer()), Some(42));
        assert!(vals.get("Wrong").is_none());

        // Write with explicit host UUID writes under ByHost/<domain>.<host>.plist.
        let mut wbuf = [0u8; 512];
        let mut wb = XpcReplyBuilder::new_simple(&mut wbuf, 0x103).unwrap();
        wb.put_int64(b"CFPreferencesOperation", 2).unwrap();
        wb.put_string(b"CFPreferencesDomain", b"com.apple.voicedial")
            .unwrap();
        wb.put_string(b"CFPreferencesHostName", b"HOSTUUID2")
            .unwrap();
        wb.put_string(b"CFPreferencesKey", b"Enabled").unwrap();
        wb.put_bool(b"CFPreferencesValue", true).unwrap();
        let wlen = wb.finish().unwrap();
        let _ = engine.handle_message(Some(&wbuf[24..wlen]), 0x103);
        assert!(byhost_dir
            .join("com.apple.voicedial.HOSTUUID2.plist")
            .is_file());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn managed_preferences_overlay_and_container_var_fallback() {
        let dir = temp_root("managed_container");
        let engine = NativeCfprefsdEngine::with_root(dir.clone());

        let mobile_prefs = dir.join("private/var/mobile/Library/Preferences");
        let managed_prefs = dir.join("private/var/Managed Preferences/mobile");
        let container_prefs = dir.join("private/var/mobile/Containers/Data/Application/APP1/Library/Preferences");
        std::fs::create_dir_all(&mobile_prefs).unwrap();
        std::fs::create_dir_all(&managed_prefs).unwrap();
        std::fs::create_dir_all(&container_prefs).unwrap();

        let mut user_sb = plist::Dictionary::new();
        user_sb.insert("UserKey".into(), plist::Value::String("ok".into()));
        plist::Value::Dictionary(user_sb)
            .to_file_binary(mobile_prefs.join("com.apple.springboard.plist"))
            .unwrap();

        let mut managed_sb = plist::Dictionary::new();
        managed_sb.insert("SBDontLockEver".into(), plist::Value::Boolean(true));
        plist::Value::Dictionary(managed_sb)
            .to_file_binary(managed_prefs.join("com.apple.springboard.plist"))
            .unwrap();

        // Normal read gets both user and managed keys.
        let reply = read_domain_values(
            &engine,
            b"com.apple.springboard",
            None,
            None,
            None,
            false,
        );
        let root = XpcDecoder::parse_root(&reply[24..]).unwrap();
        let b = XpcDecoder::data(
            XpcDecoder::dictionary_get(root, b"CFPreferencesPropertyList").unwrap(),
        )
        .unwrap();
        let vals = plist::from_bytes::<plist::Value>(b)
            .unwrap()
            .into_dictionary()
            .unwrap();
        assert_eq!(vals.get("UserKey").and_then(|v| v.as_string()), Some("ok"));
        assert_eq!(vals.get("SBDontLockEver").and_then(|v| v.as_boolean()), Some(true));

        // Managed-only read returns only managed keys.
        let mreply = read_domain_values(
            &engine,
            b"com.apple.springboard",
            None,
            None,
            None,
            true,
        );
        let mroot = XpcDecoder::parse_root(&mreply[24..]).unwrap();
        let mb = XpcDecoder::data(
            XpcDecoder::dictionary_get(mroot, b"CFPreferencesPropertyList").unwrap(),
        )
        .unwrap();
        let mvals = plist::from_bytes::<plist::Value>(mb)
            .unwrap()
            .into_dictionary()
            .unwrap();
        assert!(mvals.get("UserKey").is_none());
        assert_eq!(mvals.get("SBDontLockEver").and_then(|v| v.as_boolean()), Some(true));

        // Container lookup with `/var/...` falls back to `/private/var/...`.
        let mut app_dict = plist::Dictionary::new();
        app_dict.insert("Token".into(), plist::Value::String("abc".into()));
        plist::Value::Dictionary(app_dict)
            .to_file_binary(container_prefs.join("com.example.app.plist"))
            .unwrap();
        let creply = read_domain_values(
            &engine,
            b"com.example.app",
            None,
            None,
            Some(b"/var/mobile/Containers/Data/Application/APP1"),
            false,
        );
        let croot = XpcDecoder::parse_root(&creply[24..]).unwrap();
        let cb = XpcDecoder::data(
            XpcDecoder::dictionary_get(croot, b"CFPreferencesPropertyList").unwrap(),
        )
        .unwrap();
        let cvals = plist::from_bytes::<plist::Value>(cb)
            .unwrap()
            .into_dictionary()
            .unwrap();
        assert_eq!(cvals.get("Token").and_then(|v| v.as_string()), Some("abc"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
