use std::borrow::Cow;
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

#[derive(Default)]
struct FxHasher {
    hash: u64,
}

impl Hasher for FxHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.hash
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        const K: u64 = 0x517c_c1b7_2722_0a95;
        let mut h = self.hash;
        let mut chunks = bytes.chunks_exact(8);
        for chunk in &mut chunks {
            let word = u64::from_ne_bytes(chunk.try_into().unwrap());
            h = (h.rotate_left(5) ^ word).wrapping_mul(K);
        }
        let rem = chunks.remainder();
        if rem.len() >= 4 {
            let word = u32::from_ne_bytes(rem[..4].try_into().unwrap()) as u64;
            h = (h.rotate_left(5) ^ word).wrapping_mul(K);
            for &b in &rem[4..] {
                h = (h.rotate_left(5) ^ (b as u64)).wrapping_mul(K);
            }
        } else {
            for &b in rem {
                h = (h.rotate_left(5) ^ (b as u64)).wrapping_mul(K);
            }
        }
        self.hash = h;
    }

    #[inline]
    fn write_u32(&mut self, i: u32) {
        self.hash = (self.hash.rotate_left(5) ^ (i as u64)).wrapping_mul(0x517c_c1b7_2722_0a95);
    }

    #[inline]
    fn write_i32(&mut self, i: i32) {
        self.write_u32(i as u32);
    }

    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.hash = (self.hash.rotate_left(5) ^ i).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
}

type FxHashMap<K, V> = HashMap<K, V, BuildHasherDefault<FxHasher>>;

/// Inline-optimized subscriber list: zero heap allocation for 0 or 1 subscriber,
/// contiguous cache-friendly storage for typical fanout sizes.
#[derive(Debug, Default)]
enum SmallSubscribers {
    #[default]
    Empty,
    One((u32, i32)),
    Many(Vec<(u32, i32)>),
}

impl SmallSubscribers {
    #[inline]
    fn is_empty(&self) -> bool {
        matches!(self, Self::Empty)
    }

    #[inline]
    fn insert(&mut self, key: (u32, i32)) {
        match self {
            Self::Empty => *self = Self::One(key),
            Self::One(existing) => {
                if *existing != key {
                    let prev = *existing;
                    *self = Self::Many(vec![prev, key]);
                }
            }
            Self::Many(v) => {
                if !v.contains(&key) {
                    v.push(key);
                }
            }
        }
    }

    #[inline]
    fn remove(&mut self, key: &(u32, i32)) {
        match self {
            Self::Empty => {}
            Self::One(existing) => {
                if existing == key {
                    *self = Self::Empty;
                }
            }
            Self::Many(v) => {
                if let Some(pos) = v.iter().position(|k| k == key) {
                    v.swap_remove(pos);
                    if v.is_empty() {
                        *self = Self::Empty;
                    } else if v.len() == 1 {
                        *self = Self::One(v[0]);
                    }
                }
            }
        }
    }

    #[inline]
    fn as_slice(&self) -> &[(u32, i32)] {
        match self {
            Self::Empty => &[],
            Self::One(k) => std::slice::from_ref(k),
            Self::Many(v) => v.as_slice(),
        }
    }
}

use super::system_service::{MachServiceResult, SystemService};
use crate::darwin::abi::{KernReturn, MigReturn};
use crate::darwin::xpc::{put, word};
use crate::darwin::Process;
use crate::mig::PortDisposition;

// Apple Libnotify `notify_ipc.defs`, subsystem 1000.
const ROUTINE_CHECK: u32 = 1002;
const ROUTINE_GET_STATE: u32 = 1003;
const ROUTINE_SUSPEND: u32 = 1004;
const ROUTINE_RESUME: u32 = 1005;
const ROUTINE_SUSPEND_PID: u32 = 1006;
const ROUTINE_RESUME_PID: u32 = 1007;
const ROUTINE_POST_2: u32 = 1008;
const ROUTINE_POST_3: u32 = 1009;
const ROUTINE_POST_4: u32 = 1010;
const ROUTINE_REGISTER_PLAIN_2: u32 = 1011;
const ROUTINE_REGISTER_CHECK_2: u32 = 1012;
const ROUTINE_REGISTER_SIGNAL_2: u32 = 1013;
const ROUTINE_REGISTER_FD_2: u32 = 1014;
const ROUTINE_REGISTER_MACH_PORT_2: u32 = 1015;
const ROUTINE_CANCEL_2: u32 = 1016;
const ROUTINE_GET_STATE_2: u32 = 1017;
const ROUTINE_GET_STATE_3: u32 = 1018;
const ROUTINE_SET_STATE_2: u32 = 1019;
const ROUTINE_SET_STATE_3: u32 = 1020;
const ROUTINE_MONITOR_FILE_2: u32 = 1021;
const ROUTINE_REGENERATE: u32 = 1022;
const CHECK_IN: u32 = 1023;
const ROUTINE_DUMP: u32 = 1024;
const ROUTINE_GENERATE_COMMON_PORT: u32 = 1025;
const ROUTINE_REGISTER_COMMON_PORT: u32 = 1026;
const ROUTINE_REGISTER_MACH_PORT_3: u32 = 1027;
const FILTERED_CHECK_IN: u32 = 1028;
const ROUTINE_FILTERED_POST: u32 = 1029;
const ROUTINE_FILTERED_REGENERATE: u32 = 1030;
const ROUTINE_FILTERED_SET_STATE_2: u32 = 1031;
const ROUTINE_FILTERED_SET_STATE_3: u32 = 1032;

const IPC_VERSION: u32 = 3;
const SLOT_NONE: u32 = u32::MAX; // -1: instructs Libnotify to use IPC check instead of shm
const NDR: [u8; 8] = [0, 0, 0, 0, 1, 0, 0, 0];

const MAX_NOTIFY_NAME_LEN: usize = 512;
const MAX_NAMES: usize = 4096;
const MAX_TOKENS_PER_PID: usize = 4096;
const MAX_TOKENS_TOTAL: usize = 32_768;
const MAX_SUSPENDED_PIDS: usize = 1024;
const MAX_DELIVERIES_PER_POST: usize = 1024;
const MAX_BURST_DELIVERIES_PER_SEC: u32 = 500;
const BURST_WINDOW: Duration = Duration::from_secs(1);
const MAX_DIAG_LINES: u32 = 32;
const DIAG_MIN_INTERVAL_MS: u64 = 2000;

/// Compact bounded telemetry snapshot for [`NativeNotifydEngine`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NotifydStats {
    pub names: usize,
    pub tokens: usize,
    pub subscribed_names: usize,
    pub common_ports: usize,
    pub suspended_pids: usize,
    pub total_posts: u64,
    pub total_deliveries: u64,
    pub suppressed_posts: u64,
    pub capped_deliveries: u64,
    pub rejected_registrations: u64,
    pub pruned_names: u64,
}

/// A pending asynchronous Mach notification to deliver to a subscribed client.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotifyDelivery {
    pub target_pid: u32,
    pub target_port: u32,
    pub token: i32,
}

/// Result of handling a MIG request in [`NativeNotifydEngine`].
#[derive(Debug, Default)]
pub struct NotifydDispatchOutcome {
    /// Optional MIG reply message bytes to enqueue on the sender's `reply_port`.
    pub reply: Option<Vec<u8>>,
    /// Asynchronous Mach port wakeups to send to subscribed processes.
    pub deliveries: Vec<NotifyDelivery>,
}

#[derive(Debug)]
struct NameEntry {
    name: Arc<str>,
    boot_bit: u32,
    state: u64,
    generation: u32,
    window_start: Option<Instant>,
    window_posts: u32,
    subscribers: SmallSubscribers,
}

#[derive(Clone, Copy, Debug)]
struct TokenRegistration {
    pid: u32,
    token: i32,
    name_id: u64,
    /// Client-local receive port for Mach-port / common-port delivery (0 if plain/check).
    target_port: u32,
    last_seen_gen: u32,
    suspended: bool,
}

#[derive(Debug)]
struct NotifydState {
    next_name_id: u64,
    name_to_id: FxHashMap<Arc<str>, u64>,
    entries_by_id: FxHashMap<u64, NameEntry>,
    subscribed_names_count: usize,
    tokens: FxHashMap<(u32, i32), TokenRegistration>,
    tokens_per_pid: FxHashMap<u32, usize>,
    common_ports: FxHashMap<u32, u32>,
    suspended_pids: FxHashMap<u32, bool>,
    total_posts: u64,
    total_deliveries: u64,
    suppressed_posts: u64,
    capped_deliveries: u64,
    rejected_registrations: u64,
    pruned_names: u64,
    start_instant: Instant,
    last_diag_ms: u64,
}

impl Default for NotifydState {
    fn default() -> Self {
        Self {
            next_name_id: 1,
            name_to_id: FxHashMap::default(),
            entries_by_id: FxHashMap::default(),
            subscribed_names_count: 0,
            tokens: FxHashMap::default(),
            tokens_per_pid: FxHashMap::default(),
            common_ports: FxHashMap::default(),
            suspended_pids: FxHashMap::default(),
            total_posts: 0,
            total_deliveries: 0,
            suppressed_posts: 0,
            capped_deliveries: 0,
            rejected_registrations: 0,
            pruned_names: 0,
            start_instant: Instant::now(),
            last_diag_ms: 0,
        }
    }
}

impl NotifydState {
    fn prune_name_if_unused(&mut self, name_id: u64) -> bool {
        let should_prune = self
            .entries_by_id
            .get(&name_id)
            .map(|e| e.state == 0 && e.subscribers.is_empty())
            .unwrap_or(false);
        if !should_prune {
            return false;
        }
        if let Some(entry) = self.entries_by_id.remove(&name_id) {
            self.name_to_id.remove(&entry.name);
            self.pruned_names = self.pruned_names.saturating_add(1);
            return true;
        }
        false
    }

    fn sweep_unused_names(&mut self) -> usize {
        let stale: Vec<u64> = self
            .entries_by_id
            .iter()
            .filter_map(|(&nid, entry)| {
                (entry.state == 0 && entry.subscribers.is_empty()).then_some(nid)
            })
            .collect();
        let mut removed = 0usize;
        for nid in stale {
            if self.prune_name_if_unused(nid) {
                removed += 1;
            }
        }
        removed
    }

    fn get_or_create_name(&mut self, name: &str) -> u64 {
        if name.is_empty() || name.len() > MAX_NOTIFY_NAME_LEN {
            return 0;
        }
        if let Some(&id) = self.name_to_id.get(name) {
            return id;
        }
        if self.name_to_id.len() >= MAX_NAMES {
            self.sweep_unused_names();
            if self.name_to_id.len() >= MAX_NAMES {
                self.rejected_registrations = self.rejected_registrations.saturating_add(1);
                return 0;
            }
        }
        let id = self.next_name_id;
        self.next_name_id = self.next_name_id.wrapping_add(1).max(1);
        let shared: Arc<str> = Arc::from(name);
        let boot_bit = crate::services::locationd::match_springboard_boot_name(name).unwrap_or(0);
        self.name_to_id.insert(Arc::clone(&shared), id);
        self.entries_by_id.insert(
            id,
            NameEntry {
                name: shared,
                boot_bit,
                state: 0,
                generation: 0,
                window_start: None,
                window_posts: 0,
                subscribers: SmallSubscribers::Empty,
            },
        );
        id
    }

    #[inline]
    fn generation_of(&self, name_id: u64) -> u32 {
        self.entries_by_id
            .get(&name_id)
            .map(|e| e.generation)
            .unwrap_or(0)
    }

    #[inline]
    fn state_of(&self, name_id: u64) -> u64 {
        self.entries_by_id
            .get(&name_id)
            .map(|e| e.state)
            .unwrap_or(0)
    }

    fn set_state_by_id(&mut self, name_id: u64, val: u64) {
        let should_prune = if let Some(entry) = self.entries_by_id.get_mut(&name_id) {
            entry.state = val;
            val == 0 && entry.subscribers.is_empty()
        } else {
            false
        };
        if should_prune {
            self.prune_name_if_unused(name_id);
        }
    }

    fn remove_subscriber(&mut self, name_id: u64, key: &(u32, i32)) {
        let should_prune = if let Some(entry) = self.entries_by_id.get_mut(&name_id) {
            let was_empty = entry.subscribers.is_empty();
            entry.subscribers.remove(key);
            if !was_empty && entry.subscribers.is_empty() {
                self.subscribed_names_count = self.subscribed_names_count.saturating_sub(1);
            }
            entry.state == 0 && entry.subscribers.is_empty()
        } else {
            false
        };
        if should_prune {
            self.prune_name_if_unused(name_id);
        }
    }

    fn register_token(&mut self, reg: TokenRegistration) -> bool {
        if reg.name_id == 0 {
            self.rejected_registrations = self.rejected_registrations.saturating_add(1);
            return false;
        }
        let key = (reg.pid, reg.token);
        let is_existing = self.tokens.contains_key(&key);
        if !is_existing {
            let pid_count = self.tokens_per_pid.get(&reg.pid).copied().unwrap_or(0);
            if self.tokens.len() >= MAX_TOKENS_TOTAL || pid_count >= MAX_TOKENS_PER_PID {
                self.rejected_registrations = self.rejected_registrations.saturating_add(1);
                return false;
            }
            self.tokens_per_pid.insert(reg.pid, pid_count + 1);
        }
        if let Some(old) = self.tokens.insert(key, reg) {
            if old.name_id != reg.name_id {
                self.remove_subscriber(old.name_id, &key);
            }
        }
        if let Some(entry) = self.entries_by_id.get_mut(&reg.name_id) {
            let was_empty = entry.subscribers.is_empty();
            entry.subscribers.insert(key);
            if was_empty && !entry.subscribers.is_empty() {
                self.subscribed_names_count += 1;
            }
        }
        true
    }

    fn cancel_token(&mut self, pid: u32, token: i32) {
        let key = (pid, token);
        if let Some(old) = self.tokens.remove(&key) {
            if let Some(cnt) = self.tokens_per_pid.get_mut(&pid) {
                *cnt = cnt.saturating_sub(1);
                if *cnt == 0 {
                    self.tokens_per_pid.remove(&pid);
                }
            }
            self.remove_subscriber(old.name_id, &key);
        }
    }

    fn unregister_pid(&mut self, pid: u32) {
        let mut removed = Vec::new();
        self.tokens.retain(|&(p, _), reg| {
            if p == pid {
                removed.push((reg.name_id, (p, reg.token)));
                false
            } else {
                true
            }
        });
        for (name_id, key) in removed {
            self.remove_subscriber(name_id, &key);
        }
        self.tokens_per_pid.remove(&pid);
        self.common_ports.remove(&pid);
        self.suspended_pids.remove(&pid);
    }

    fn post_by_name_without_alloc(&mut self, name: &str) -> (u64, Vec<NotifyDelivery>) {
        if let Some(&name_id) = self.name_to_id.get(name) {
            return (name_id, self.post_by_id(name_id));
        }
        self.total_posts = self.total_posts.saturating_add(1);
        crate::services::locationd::observe_native_notify_post(name);
        (0, Vec::new())
    }

    fn post_by_id(&mut self, name_id: u64) -> Vec<NotifyDelivery> {
        self.total_posts = self.total_posts.saturating_add(1);
        let Some(entry) = self.entries_by_id.get_mut(&name_id) else {
            return Vec::new();
        };
        if entry.boot_bit != 0 {
            crate::services::locationd::record_springboard_boot_bit(entry.boot_bit);
        }
        entry.generation = entry.generation.wrapping_add(1);
        let now = Instant::now();
        let throttled = match entry.window_start {
            Some(start) if now.duration_since(start) < BURST_WINDOW => {
                entry.window_posts = entry.window_posts.saturating_add(1);
                entry.window_posts > MAX_BURST_DELIVERIES_PER_SEC
            }
            _ => {
                entry.window_start = Some(now);
                entry.window_posts = 1;
                false
            }
        };
        if throttled {
            self.suppressed_posts = self.suppressed_posts.saturating_add(1);
            return Vec::new();
        }
        if entry.subscribers.is_empty() {
            return Vec::new();
        }
        let subs = entry.subscribers.as_slice();
        let cap = subs.len().min(MAX_DELIVERIES_PER_POST);
        let mut deliveries = Vec::with_capacity(cap);
        let has_suspended = !self.suspended_pids.is_empty();
        for key in subs {
            if deliveries.len() >= MAX_DELIVERIES_PER_POST {
                self.capped_deliveries = self.capped_deliveries.saturating_add(1);
                break;
            }
            let Some(reg) = self.tokens.get(key) else {
                continue;
            };
            if reg.target_port == 0 || reg.suspended {
                continue;
            }
            if has_suspended && self.suspended_pids.get(&reg.pid).copied().unwrap_or(false) {
                continue;
            }
            deliveries.push(NotifyDelivery {
                target_pid: reg.pid,
                target_port: reg.target_port,
                token: reg.token,
            });
        }
        self.total_deliveries = self.total_deliveries.saturating_add(deliveries.len() as u64);
        deliveries
    }

    fn stats(&self) -> NotifydStats {
        NotifydStats {
            names: self.name_to_id.len(),
            tokens: self.tokens.len(),
            subscribed_names: self.subscribed_names_count,
            common_ports: self.common_ports.len(),
            suspended_pids: self.suspended_pids.len(),
            total_posts: self.total_posts,
            total_deliveries: self.total_deliveries,
            suppressed_posts: self.suppressed_posts,
            capped_deliveries: self.capped_deliveries,
            rejected_registrations: self.rejected_registrations,
            pruned_names: self.pruned_names,
        }
    }

    fn maybe_format_diag(&mut self, force: bool) -> Option<String> {
        let elapsed_ms = self.start_instant.elapsed().as_millis() as u64;
        if !force && elapsed_ms.saturating_sub(self.last_diag_ms) < DIAG_MIN_INTERVAL_MS {
            return None;
        }
        self.last_diag_ms = elapsed_ms;
        let s = self.stats();
        Some(format!(
            "[native-notifyd] names={} subs={} tokens={} common_ports={} susp_pids={} posts={} deliveries={} suppressed={} capped={} rejected={} pruned={}",
            s.names,
            s.subscribed_names,
            s.tokens,
            s.common_ports,
            s.suspended_pids,
            s.total_posts,
            s.total_deliveries,
            s.suppressed_posts,
            s.capped_deliveries,
            s.rejected_registrations,
            s.pruned_names
        ))
    }
}

/// Native cross-VPM replacement for iOS `notifyd` (`com.apple.system.notification_center`).
///
/// Implements Apple's `notify_ipc.defs` (subsystem 1000) MIG protocol in-process
/// inside `MachHub`, eliminating the `notifyd` virtual process and routing
/// Darwin notifications (`notify_post`, `notify_register_dispatch`,
/// `notify_register_mach_port`, `notify_register_check`, `notify_get_state`,
/// `notify_set_state`) with O(1) in-memory dispatch.
#[derive(Debug, Default)]
pub struct NativeNotifydEngine {
    state: RwLock<NotifydState>,
    diag_lines: AtomicU32,
    req_count: AtomicU64,
}

impl NativeNotifydEngine {
    pub fn new() -> Self {
        Self::default()
    }

    /// Snapshot bounded runtime counters for diagnostics and regression tests.
    pub fn stats(&self) -> NotifydStats {
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        st.stats()
    }

    /// Format a single-line bounded diagnostic summary of internal table sizes and counters.
    pub fn summary_line(&self) -> String {
        let s = self.stats();
        format!(
            "[native-notifyd] names={} subs={} tokens={} common_ports={} susp_pids={} posts={} deliveries={} suppressed={} capped={} rejected={} pruned={}",
            s.names,
            s.subscribed_names,
            s.tokens,
            s.common_ports,
            s.suspended_pids,
            s.total_posts,
            s.total_deliveries,
            s.suppressed_posts,
            s.capped_deliveries,
            s.rejected_registrations,
            s.pruned_names
        )
    }

    fn maybe_emit_diag(&self, force: bool) {
        static TRACE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        let trace = *TRACE.get_or_init(|| std::env::var_os("HM_TRACE_NOTIFYD").is_some());
        if !force && !trace {
            return;
        }
        if self.diag_lines.load(Ordering::Relaxed) >= MAX_DIAG_LINES {
            return;
        }
        let line = {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            st.maybe_format_diag(false)
        };
        if let Some(msg) = line {
            if self.diag_lines.fetch_add(1, Ordering::Relaxed) < MAX_DIAG_LINES {
                eprintln!("{msg}");
            }
        }
    }

    /// Clean up all notification subscriptions and common port state when a
    /// virtual process exits.
    pub fn unregister_pid(&self, pid: u32) {
        let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
        st.unregister_pid(pid);
    }

    /// Host-originated `notify_set_state` + `notify_post` for `name` (used by the native
    /// `locationd` replacement). Returns the Mach wakeups to deliver to subscribers.
    pub fn host_set_state_and_post(&self, name: &str, value: u64) -> Vec<NotifyDelivery> {
        let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
        let id = st.get_or_create_name(name);
        if id == 0 {
            return Vec::new();
        }
        st.set_state_by_id(id, value);
        st.post_by_id(id)
    }

    /// Build a 24-byte Mach notification message carrying `token` in `msgh_id`,
    /// which `libsystem_notify` dispatches on the client's registered Mach port.
    pub fn build_delivery_message(delivery: NotifyDelivery) -> Vec<u8> {
        let mut msg = vec![0u8; 24];
        // local = MACH_MSG_TYPE_PORT_SEND (17)
        put(&mut msg, 0, (PortDisposition::MoveSend.raw()) << 8);
        put(&mut msg, 4, 24);
        put(&mut msg, 8, 0);
        put(&mut msg, 12, delivery.target_port);
        put(&mut msg, 16, 0);
        put(&mut msg, 20, delivery.token as u32);
        msg
    }

    fn reply_disposition(request_bits: u32) -> Option<u32> {
        match PortDisposition::from_raw((request_bits >> 8) & 0xff) {
            Some(PortDisposition::MoveSendOnce | PortDisposition::MakeSendOnce) => {
                Some(PortDisposition::MoveSendOnce.raw())
            }
            Some(
                PortDisposition::MoveSend | PortDisposition::CopySend | PortDisposition::MakeSend,
            ) => Some(PortDisposition::MoveSend.raw()),
            _ => None,
        }
    }

    fn read_u64(buf: &[u8], off: usize) -> Option<u64> {
        let slice = buf.get(off..off + 8)?;
        Some(u64::from_le_bytes(slice.try_into().ok()?))
    }

    fn write_u64(buf: &mut [u8], off: usize, val: u64) {
        if let Some(dst) = buf.get_mut(off..off + 8) {
            dst.copy_from_slice(&val.to_le_bytes());
        }
    }

    /// Parse a MIG inline `c_string[*:512]` (`notify_name`) starting at `off`
    /// (right after NDR). Returns `(name, next_aligned_offset)` without heap
    /// allocation for valid UTF-8 names.
    #[inline]
    fn parse_mig_cstring(buf: &[u8], off: usize) -> Option<(Cow<'_, str>, usize)> {
        let _str_off = word(buf, off)? as usize;
        let count = word(buf, off + 4)? as usize;
        if count > MAX_NOTIFY_NAME_LEN + 1 {
            return None;
        }
        let data_start = off.checked_add(8)?;
        let data_end = data_start.checked_add(count)?;
        let raw = buf.get(data_start..data_end)?;
        let nul_trimmed = match raw.iter().position(|&b| b == 0) {
            Some(pos) => &raw[..pos],
            None => raw,
        };
        if nul_trimmed.is_empty() || nul_trimmed.len() > MAX_NOTIFY_NAME_LEN {
            return None;
        }
        let name = String::from_utf8_lossy(nul_trimmed);
        let aligned = (data_end + 3) & !3;
        Some((name, aligned))
    }

    fn make_simple_reply(
        reply_port: u32,
        disp: u32,
        req_id: u32,
        total_len: usize,
        ret_code: i32,
    ) -> Vec<u8> {
        let mut buf = vec![0u8; total_len];
        put(&mut buf, 0, disp << 8);
        put(&mut buf, 4, total_len as u32);
        put(&mut buf, 12, reply_port);
        put(&mut buf, 20, req_id.wrapping_add(100));
        buf[24..32].copy_from_slice(&NDR);
        put(&mut buf, 32, ret_code as u32);
        buf
    }

    fn make_port_reply(
        reply_port: u32,
        disp: u32,
        req_id: u32,
        out_port: u32,
        status: u32,
    ) -> Vec<u8> {
        let mut buf = vec![0u8; 52];
        put(&mut buf, 0, 0x8000_0000 | (disp << 8));
        put(&mut buf, 4, 52);
        put(&mut buf, 12, reply_port);
        put(&mut buf, 20, req_id.wrapping_add(100));
        put(&mut buf, 24, 1); // msgh_descriptor_count
        put(&mut buf, 28, out_port);
        put(&mut buf, 32, 0);
        put(&mut buf, 36, PortDisposition::MoveReceive.descriptor_word());
        buf[40..48].copy_from_slice(&NDR);
        put(&mut buf, 48, status);
        buf
    }

    /// Dispatch a `notify_ipc` MIG message from `sender`.
    pub fn handle_mig(&self, sender: &Process, request: &[u8]) -> NotifydDispatchOutcome {
        let mut outcome = NotifydDispatchOutcome::default();
        let Some(request_bits) = word(request, 0) else {
            return outcome;
        };
        let Some(reply_port) = word(request, 12) else {
            return outcome;
        };
        let Some(id) = word(request, 20) else {
            return outcome;
        };
        let mut hit_limit = false;
        let _req_no = self.req_count.fetch_add(1, Ordering::Relaxed);
        let complex = (request_bits & 0x8000_0000) != 0;
        let disp = if reply_port != 0 {
            Self::reply_disposition(request_bits)
        } else {
            None
        };
        let body_after_ndr = if complex {
            let desc_count = word(request, 24).unwrap_or(0) as usize;
            28usize.saturating_add(desc_count.saturating_mul(12)).saturating_add(8)
        } else {
            32
        };

        match id {
            CHECK_IN | FILTERED_CHECK_IN => {
                if let Some(d) = disp {
                    let mut reply = Self::make_simple_reply(
                        reply_port,
                        d,
                        id,
                        48,
                        KernReturn::Success.code() as i32,
                    );
                    put(&mut reply, 36, IPC_VERSION);
                    put(&mut reply, 40, 0); // server_pid = 0 (in-process)
                    put(&mut reply, 44, 0); // status = NOTIFY_STATUS_OK
                    outcome.reply = Some(reply);
                }
            }

            ROUTINE_GENERATE_COMMON_PORT => {
                if let Some(d) = disp {
                    let port = {
                        let existing = {
                            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                            st.common_ports.get(&sender.pid).copied().unwrap_or(0)
                        };
                        if existing != 0 && sender.ports.has_receive(existing) {
                            existing
                        } else {
                            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                            let existing = st.common_ports.get(&sender.pid).copied().unwrap_or(0);
                            if existing != 0 && sender.ports.has_receive(existing) {
                                existing
                            } else if let Ok(p) = sender.ports.construct(0) {
                                st.common_ports.insert(sender.pid, p);
                                p
                            } else {
                                0
                            }
                        }
                    };
                    if port != 0 {
                        outcome.reply = Some(Self::make_port_reply(reply_port, d, id, port, 0));
                    } else {
                        outcome.reply = Some(Self::make_simple_reply(
                            reply_port,
                            d,
                            id,
                            36,
                            MigReturn::ServerDied.as_i32(),
                        ));
                    }
                }
            }

            ROUTINE_REGISTER_COMMON_PORT => {
                if let Some((name, next)) = Self::parse_mig_cstring(request, body_after_ndr) {
                    let token = word(request, next).unwrap_or(0) as i32;
                    let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                    let name_id = st.get_or_create_name(&name);
                    let gen = st.generation_of(name_id);
                    let common_port = st.common_ports.get(&sender.pid).copied().unwrap_or(0);
                    if !st.register_token(TokenRegistration {
                        pid: sender.pid,
                        token,
                        name_id,
                        target_port: common_port,
                        last_seen_gen: gen,
                        suspended: false,
                    }) {
                        hit_limit = true;
                    }
                }
            }

            ROUTINE_REGISTER_MACH_PORT_2 => {
                let target_port = if complex {
                    word(request, 28).unwrap_or(0)
                } else {
                    0
                };
                if let Some((name, next)) = Self::parse_mig_cstring(request, body_after_ndr) {
                    let token = word(request, next).unwrap_or(0) as i32;
                    let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                    let name_id = st.get_or_create_name(&name);
                    let gen = st.generation_of(name_id);
                    if !st.register_token(TokenRegistration {
                        pid: sender.pid,
                        token,
                        name_id,
                        target_port,
                        last_seen_gen: gen,
                        suspended: false,
                    }) {
                        hit_limit = true;
                    }
                }
            }

            ROUTINE_REGISTER_MACH_PORT_3 => {
                if let Some(d) = disp {
                    if let Some((name, next)) = Self::parse_mig_cstring(request, body_after_ndr) {
                        let token = word(request, next).unwrap_or(0) as i32;
                        let port = sender.ports.construct(0).unwrap_or(0);
                        if port != 0 {
                            let ok = {
                                let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                                let name_id = st.get_or_create_name(&name);
                                let gen = st.generation_of(name_id);
                                st.register_token(TokenRegistration {
                                    pid: sender.pid,
                                    token,
                                    name_id,
                                    target_port: port,
                                    last_seen_gen: gen,
                                    suspended: false,
                                })
                            };
                            if ok {
                                outcome.reply =
                                    Some(Self::make_port_reply(reply_port, d, id, port, 0));
                            } else {
                                sender.ports.discard_unpublished(port);
                                hit_limit = true;
                                outcome.reply = Some(Self::make_simple_reply(
                                    reply_port,
                                    d,
                                    id,
                                    36,
                                    MigReturn::ServerDied.as_i32(),
                                ));
                            }
                        } else {
                            outcome.reply = Some(Self::make_simple_reply(
                                reply_port,
                                d,
                                id,
                                36,
                                MigReturn::ServerDied.as_i32(),
                            ));
                        }
                    } else {
                        outcome.reply = Some(Self::make_simple_reply(
                            reply_port,
                            d,
                            id,
                            36,
                            MigReturn::BadArguments.as_i32(),
                        ));
                    }
                }
            }

            ROUTINE_REGISTER_PLAIN_2 | ROUTINE_REGISTER_SIGNAL_2 | ROUTINE_REGISTER_FD_2 => {
                if let Some((name, next)) = Self::parse_mig_cstring(request, body_after_ndr) {
                    let token = word(request, next).unwrap_or(0) as i32;
                    let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                    let name_id = st.get_or_create_name(&name);
                    let gen = st.generation_of(name_id);
                    if !st.register_token(TokenRegistration {
                        pid: sender.pid,
                        token,
                        name_id,
                        target_port: 0,
                        last_seen_gen: gen,
                        suspended: false,
                    }) {
                        hit_limit = true;
                    }
                }
            }

            ROUTINE_REGISTER_CHECK_2 => {
                if let Some(d) = disp {
                    if let Some((name, next)) = Self::parse_mig_cstring(request, body_after_ndr) {
                        let token = word(request, next).unwrap_or(0) as i32;
                        let (name_id, ok) = {
                            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                            let name_id = st.get_or_create_name(&name);
                            let gen = st.generation_of(name_id);
                            let ok = st.register_token(TokenRegistration {
                                pid: sender.pid,
                                token,
                                name_id,
                                target_port: 0,
                                // Force first notify_check() to report 1 just like Libnotify expects.
                                last_seen_gen: gen.wrapping_sub(1),
                                suspended: false,
                            });
                            (name_id, ok)
                        };
                        if !ok {
                            hit_limit = true;
                        }
                        // Reply: Head(24) + NDR(8) + RetCode(4) + size(4) + slot(4) + name_id(8) + status(4) = 56
                        let mut reply = Self::make_simple_reply(reply_port, d, id, 56, 0);
                        put(&mut reply, 36, 0); // size
                        put(&mut reply, 40, SLOT_NONE); // slot = -1 (no shm)
                        Self::write_u64(&mut reply, 44, if ok { name_id } else { 0 });
                        put(&mut reply, 52, if ok { 0 } else { 1 }); // status = OK / FAILED
                        outcome.reply = Some(reply);
                    } else {
                        outcome.reply = Some(Self::make_simple_reply(
                            reply_port,
                            d,
                            id,
                            36,
                            MigReturn::BadArguments.as_i32(),
                        ));
                    }
                }
            }

            ROUTINE_CHECK => {
                if let Some(d) = disp {
                    let token = word(request, body_after_ndr).unwrap_or(0) as i32;
                    let changed = {
                        // Fast read path: if generation hasn't changed, avoid write lock!
                        let fast_unchanged = {
                            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                            match st.tokens.get(&(sender.pid, token)) {
                                Some(reg) => st.generation_of(reg.name_id) == reg.last_seen_gen,
                                None => true,
                            }
                        };
                        if fast_unchanged {
                            0u32
                        } else {
                            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                            let st_ref = &mut *st;
                            if let Some(mut_reg) = st_ref.tokens.get_mut(&(sender.pid, token)) {
                                let cur_gen = st_ref
                                    .entries_by_id
                                    .get(&mut_reg.name_id)
                                    .map(|e| e.generation)
                                    .unwrap_or(0);
                                let diff = cur_gen != mut_reg.last_seen_gen;
                                mut_reg.last_seen_gen = cur_gen;
                                u32::from(diff)
                            } else {
                                0u32
                            }
                        }
                    };
                    // Reply: Head(24) + NDR(8) + RetCode(4) + check(4) + status(4) = 44
                    let mut reply = Self::make_simple_reply(reply_port, d, id, 44, 0);
                    put(&mut reply, 36, changed);
                    put(&mut reply, 40, 0);
                    outcome.reply = Some(reply);
                }
            }

            ROUTINE_POST_2 => {
                let (name_id, deliveries) =
                    if let Some((name, _)) = Self::parse_mig_cstring(request, body_after_ndr) {
                        let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                        let prev_suppressed = st.suppressed_posts;
                        let res = st.post_by_name_without_alloc(&name);
                        if st.suppressed_posts > prev_suppressed {
                            hit_limit = true;
                        }
                        res
                    } else {
                        (0, Vec::new())
                    };
                outcome.deliveries = deliveries;
                if let Some(d) = disp {
                    // Reply: Head(24) + NDR(8) + RetCode(4) + name_id(8) + status(4) = 48
                    let mut reply = Self::make_simple_reply(reply_port, d, id, 48, 0);
                    Self::write_u64(&mut reply, 36, name_id);
                    put(&mut reply, 44, 0);
                    outcome.reply = Some(reply);
                }
            }

            ROUTINE_POST_3 => {
                if let Some(name_id) = Self::read_u64(request, body_after_ndr) {
                    let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                    let prev_suppressed = st.suppressed_posts;
                    outcome.deliveries = st.post_by_id(name_id);
                    if st.suppressed_posts > prev_suppressed {
                        hit_limit = true;
                    }
                }
            }

            ROUTINE_POST_4 | ROUTINE_FILTERED_POST => {
                if let Some((name, _)) = Self::parse_mig_cstring(request, body_after_ndr) {
                    let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                    let prev_suppressed = st.suppressed_posts;
                    let (_, deliveries) = st.post_by_name_without_alloc(&name);
                    outcome.deliveries = deliveries;
                    if st.suppressed_posts > prev_suppressed {
                        hit_limit = true;
                    }
                }
            }

            ROUTINE_GET_STATE => {
                if let Some(d) = disp {
                    let token = word(request, body_after_ndr).unwrap_or(0) as i32;
                    let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                    let val = st
                        .tokens
                        .get(&(sender.pid, token))
                        .map(|r| st.state_of(r.name_id))
                        .unwrap_or(0);
                    // Reply: Head(24) + NDR(8) + RetCode(4) + state(8) + status(4) = 48
                    let mut reply = Self::make_simple_reply(reply_port, d, id, 48, 0);
                    Self::write_u64(&mut reply, 36, val);
                    put(&mut reply, 44, 0);
                    outcome.reply = Some(reply);
                }
            }

            ROUTINE_GET_STATE_2 => {
                if let Some(d) = disp {
                    let name_id = Self::read_u64(request, body_after_ndr).unwrap_or(0);
                    let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                    let val = st.state_of(name_id);
                    let mut reply = Self::make_simple_reply(reply_port, d, id, 48, 0);
                    Self::write_u64(&mut reply, 36, val);
                    put(&mut reply, 44, 0);
                    outcome.reply = Some(reply);
                }
            }

            ROUTINE_GET_STATE_3 => {
                if let Some(d) = disp {
                    let token = word(request, body_after_ndr).unwrap_or(0) as i32;
                    let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                    let (val, nid) = st
                        .tokens
                        .get(&(sender.pid, token))
                        .map(|r| (st.state_of(r.name_id), r.name_id))
                        .unwrap_or((0, 0));
                    // Reply: Head(24) + NDR(8) + RetCode(4) + state(8) + nid(8) + status(4) = 56
                    let mut reply = Self::make_simple_reply(reply_port, d, id, 56, 0);
                    Self::write_u64(&mut reply, 36, val);
                    Self::write_u64(&mut reply, 44, nid);
                    put(&mut reply, 52, 0);
                    outcome.reply = Some(reply);
                }
            }

            ROUTINE_SET_STATE_2 | ROUTINE_FILTERED_SET_STATE_2 => {
                if let (Some(name_id), Some(val)) = (
                    Self::read_u64(request, body_after_ndr),
                    Self::read_u64(request, body_after_ndr + 8),
                ) {
                    let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                    st.set_state_by_id(name_id, val);
                }
            }

            ROUTINE_SET_STATE_3 | ROUTINE_FILTERED_SET_STATE_3 => {
                let token = word(request, body_after_ndr).unwrap_or(0) as i32;
                let val = Self::read_u64(request, body_after_ndr + 4).unwrap_or(0);
                let nid = {
                    let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                    if let Some(reg) = st.tokens.get(&(sender.pid, token)).copied() {
                        st.set_state_by_id(reg.name_id, val);
                        reg.name_id
                    } else {
                        0
                    }
                };
                if let Some(d) = disp {
                    // Reply: Head(24) + NDR(8) + RetCode(4) + nid(8) + status(4) = 48
                    let mut reply = Self::make_simple_reply(reply_port, d, id, 48, 0);
                    Self::write_u64(&mut reply, 36, nid);
                    put(&mut reply, 44, 0);
                    outcome.reply = Some(reply);
                }
            }

            ROUTINE_CANCEL_2 => {
                let token = word(request, body_after_ndr).unwrap_or(0) as i32;
                let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                st.cancel_token(sender.pid, token);
            }

            ROUTINE_SUSPEND => {
                let token = word(request, body_after_ndr).unwrap_or(0) as i32;
                {
                    let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                    if let Some(reg) = st.tokens.get_mut(&(sender.pid, token)) {
                        reg.suspended = true;
                    }
                }
                if let Some(d) = disp {
                    let mut reply = Self::make_simple_reply(reply_port, d, id, 40, 0);
                    put(&mut reply, 36, 0);
                    outcome.reply = Some(reply);
                }
            }

            ROUTINE_RESUME => {
                let token = word(request, body_after_ndr).unwrap_or(0) as i32;
                {
                    let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                    if let Some(reg) = st.tokens.get_mut(&(sender.pid, token)) {
                        reg.suspended = false;
                    }
                }
                if let Some(d) = disp {
                    let mut reply = Self::make_simple_reply(reply_port, d, id, 40, 0);
                    put(&mut reply, 36, 0);
                    outcome.reply = Some(reply);
                }
            }

            ROUTINE_SUSPEND_PID => {
                let pid = word(request, body_after_ndr).unwrap_or(sender.pid);
                let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                if st.suspended_pids.contains_key(&pid)
                    || st.suspended_pids.len() < MAX_SUSPENDED_PIDS
                {
                    st.suspended_pids.insert(pid, true);
                } else {
                    hit_limit = true;
                }
            }

            ROUTINE_RESUME_PID => {
                let pid = word(request, body_after_ndr).unwrap_or(sender.pid);
                let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                st.suspended_pids.remove(&pid);
            }

            ROUTINE_REGENERATE | ROUTINE_FILTERED_REGENERATE => {
                let target_port = if complex {
                    word(request, 28).unwrap_or(0)
                } else {
                    0
                };
                let (name_id, ok) =
                    if let Some((name, next)) = Self::parse_mig_cstring(request, body_after_ndr) {
                        let token = word(request, next).unwrap_or(0) as i32;
                        let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                        let nid = st.get_or_create_name(&name);
                        let gen = st.generation_of(nid);
                        let port = if target_port != 0 {
                            target_port
                        } else {
                            st.common_ports.get(&sender.pid).copied().unwrap_or(0)
                        };
                        let ok = st.register_token(TokenRegistration {
                            pid: sender.pid,
                            token,
                            name_id: nid,
                            target_port: port,
                            last_seen_gen: gen,
                            suspended: false,
                        });
                        if !ok {
                            hit_limit = true;
                        }
                        (nid, ok)
                    } else {
                        (0, false)
                    };
                if let Some(d) = disp {
                    // Reply: Head(24) + NDR(8) + RetCode(4) + new_slot(4) + new_name_id(8) + status(4) = 52
                    let mut reply = Self::make_simple_reply(reply_port, d, id, 52, 0);
                    put(&mut reply, 36, SLOT_NONE);
                    Self::write_u64(&mut reply, 40, if ok { name_id } else { 0 });
                    put(&mut reply, 48, if ok { 0 } else { 1 });
                    outcome.reply = Some(reply);
                }
            }

            ROUTINE_MONITOR_FILE_2 => {
                // Simpleroutine: accept silently.
            }

            ROUTINE_DUMP => {
                if let Some(d) = disp {
                    outcome.reply = Some(Self::make_simple_reply(reply_port, d, id, 36, 0));
                }
            }

            _ => {
                if let Some(d) = disp {
                    outcome.reply = Some(Self::make_simple_reply(
                        reply_port,
                        d,
                        id,
                        36,
                        MigReturn::BadId.as_i32(),
                    ));
                }
            }
        }

        self.maybe_emit_diag(hit_limit);
        outcome
    }
}

#[derive(Debug, Default)]
pub struct NotificationCenterService;

impl SystemService for NotificationCenterService {
    fn name(&self) -> &'static str {
        "com.apple.system.notification_center"
    }

    fn bootstrap_port(&self, process: &Process) -> Option<u32> {
        let existing = process.notification_center_port.load(Ordering::Acquire);
        if existing != 0 && process.ports.has_receive(existing) {
            return Some(existing);
        }
        let candidate = process.ports.construct(0x10).ok()?;
        match process.notification_center_port.compare_exchange(
            0,
            candidate,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => Some(candidate),
            Err(existing) => {
                process.ports.discard_unpublished(candidate);
                (existing != 0 && process.ports.has_receive(existing)).then_some(existing)
            }
        }
    }

    fn handle_mach(
        &self,
        request: &[u8],
        remote_dest: u32,
        process: &Process,
        reply_buf: &mut [u8],
    ) -> Option<MachServiceResult> {
        if remote_dest == 0
            || process.notification_center_port.load(Ordering::Acquire) != remote_dest
        {
            return None;
        }
        let reply_port = word(request, 12)?;
        if reply_port == 0 {
            return None;
        }
        let id = word(request, 20)?;
        let request_bits = word(request, 0)?;
        let disposition = NativeNotifydEngine::reply_disposition(request_bits)?;
        let result = match id {
            CHECK_IN | FILTERED_CHECK_IN if request.len() == 24 && request_bits >> 31 == 0 => {
                KernReturn::Success.code() as i32
            }
            CHECK_IN | FILTERED_CHECK_IN => MigReturn::BadArguments.as_i32(),
            _ => MigReturn::BadId.as_i32(),
        };
        let length = if result == 0 { 48 } else { 36 };
        reply_buf.get_mut(..length)?.fill(0);
        put(reply_buf, 0, disposition << 8);
        put(reply_buf, 4, length as u32);
        put(reply_buf, 12, reply_port);
        put(reply_buf, 20, id.wrapping_add(100));
        reply_buf[24..32].copy_from_slice(&NDR);
        put(reply_buf, 32, result as u32);
        if result == 0 {
            put(reply_buf, 36, IPC_VERSION);
            // Libnotify only installs a process-exit watch for a nonzero
            // server PID. This endpoint has no independently running daemon.
            put(reply_buf, 40, 0);
        }
        Some(MachServiceResult::Reply(length))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_mig_cstring_req(id: u32, reply_port: u32, name: &str, extra_words: &[u32]) -> Vec<u8> {
        let mut name_bytes = name.as_bytes().to_vec();
        name_bytes.push(0);
        let cnt = name_bytes.len() as u32;
        while name_bytes.len() % 4 != 0 {
            name_bytes.push(0);
        }
        let total = 32 + 8 + name_bytes.len() + extra_words.len() * 4;
        let mut buf = vec![0u8; total];
        let bits = if reply_port != 0 { 0x1513 } else { 0x0013 };
        put(&mut buf, 0, bits);
        put(&mut buf, 4, total as u32);
        put(&mut buf, 12, reply_port);
        put(&mut buf, 20, id);
        buf[24..32].copy_from_slice(&NDR);
        put(&mut buf, 32, 0);
        put(&mut buf, 36, cnt);
        buf[40..40 + name_bytes.len()].copy_from_slice(&name_bytes);
        let mut off = 40 + name_bytes.len();
        for &w in extra_words {
            put(&mut buf, off, w);
            off += 4;
        }
        buf
    }

    #[test]
    fn common_port_cross_process_post_delivers_token_and_state() {
        let engine = NativeNotifydEngine::new();
        let proc_sub = Process::new(26, 1, 26);
        let proc_pub = Process::new(50, 1, 50);

        // 1. Subscriber requests common port (1025)
        let reply_p = proc_sub.ports.construct(0).unwrap();
        let mut gen_req = vec![0u8; 24];
        put(&mut gen_req, 0, 0x1513);
        put(&mut gen_req, 4, 24);
        put(&mut gen_req, 12, reply_p);
        put(&mut gen_req, 20, ROUTINE_GENERATE_COMMON_PORT);
        let gen_out = engine.handle_mig(&proc_sub, &gen_req);
        let gen_reply = gen_out.reply.expect("common port reply");
        assert_eq!(gen_reply.len(), 52);
        let common_port = word(&gen_reply, 28).unwrap();
        assert_ne!(common_port, 0);
        assert!(proc_sub.ports.has_receive(common_port));

        // 2. Subscriber registers token 7 on common port (1026)
        let reg_req = build_mig_cstring_req(
            ROUTINE_REGISTER_COMMON_PORT,
            0,
            "com.apple.springboard.lockstate",
            &[7],
        );
        let reg_out = engine.handle_mig(&proc_sub, &reg_req);
        assert!(reg_out.reply.is_none());

        // 3. Subscriber sets state=42 via token 7 (1020)
        let set_reply_p = proc_sub.ports.construct(0).unwrap();
        let mut set_req = vec![0u8; 48];
        put(&mut set_req, 0, 0x1513);
        put(&mut set_req, 4, 48);
        put(&mut set_req, 12, set_reply_p);
        put(&mut set_req, 20, ROUTINE_SET_STATE_3);
        set_req[24..32].copy_from_slice(&NDR);
        put(&mut set_req, 32, 7);
        NativeNotifydEngine::write_u64(&mut set_req, 36, 42);
        let set_out = engine.handle_mig(&proc_sub, &set_req);
        let set_reply = set_out.reply.expect("set_state_3 reply");
        let nid = NativeNotifydEngine::read_u64(&set_reply, 36).unwrap();
        assert_ne!(nid, 0);

        // 4. Publisher posts notification (1008) -> must generate delivery to proc_sub
        let post_reply_p = proc_pub.ports.construct(0).unwrap();
        let post_req = build_mig_cstring_req(
            ROUTINE_POST_2,
            post_reply_p,
            "com.apple.springboard.lockstate",
            &[0],
        );
        let post_out = engine.handle_mig(&proc_pub, &post_req);
        assert!(post_out.reply.is_some());
        assert_eq!(
            post_out.deliveries,
            vec![NotifyDelivery {
                target_pid: 26,
                target_port: common_port,
                token: 7,
            }]
        );

        // 5. Publisher reads state by name_id (1017) -> sees 42
        let get_reply_p = proc_pub.ports.construct(0).unwrap();
        let mut get_req = vec![0u8; 40];
        put(&mut get_req, 0, 0x1513);
        put(&mut get_req, 4, 40);
        put(&mut get_req, 12, get_reply_p);
        put(&mut get_req, 20, ROUTINE_GET_STATE_2);
        get_req[24..32].copy_from_slice(&NDR);
        NativeNotifydEngine::write_u64(&mut get_req, 32, nid);
        let get_out = engine.handle_mig(&proc_pub, &get_req);
        let get_reply = get_out.reply.expect("get_state_2 reply");
        assert_eq!(NativeNotifydEngine::read_u64(&get_reply, 36), Some(42));
    }

    #[test]
    fn inverted_index_tracks_cancel_reregister_and_pid_exit() {
        let engine = NativeNotifydEngine::new();
        let proc_a = Process::new(101, 1, 101);
        let proc_b = Process::new(102, 1, 102);

        // Generate common ports for both subscribers.
        for proc in [&proc_a, &proc_b] {
            let rp = proc.ports.construct(0).unwrap();
            let mut gen_req = vec![0u8; 24];
            put(&mut gen_req, 0, 0x1513);
            put(&mut gen_req, 4, 24);
            put(&mut gen_req, 12, rp);
            put(&mut gen_req, 20, ROUTINE_GENERATE_COMMON_PORT);
            assert!(engine.handle_mig(proc, &gen_req).reply.is_some());
        }

        // Both subscribe to "com.test.alpha" with token 1.
        let reg_a = build_mig_cstring_req(ROUTINE_REGISTER_COMMON_PORT, 0, "com.test.alpha", &[1]);
        engine.handle_mig(&proc_a, &reg_a);
        engine.handle_mig(&proc_b, &reg_a);

        // Post "com.test.alpha" -> both receive delivery.
        let post_alpha = build_mig_cstring_req(ROUTINE_POST_4, 0, "com.test.alpha", &[]);
        assert_eq!(engine.handle_mig(&proc_a, &post_alpha).deliveries.len(), 2);

        // proc_a re-registers token 1 to "com.test.beta" -> removed from alpha index.
        let rereg_a = build_mig_cstring_req(ROUTINE_REGISTER_COMMON_PORT, 0, "com.test.beta", &[1]);
        engine.handle_mig(&proc_a, &rereg_a);
        let after_rereg = engine.handle_mig(&proc_a, &post_alpha).deliveries;
        assert_eq!(after_rereg.len(), 1);
        assert_eq!(after_rereg[0].target_pid, 102);

        // proc_b cancels token 1 -> alpha has 0 subscribers.
        let mut cancel_req = vec![0u8; 36];
        put(&mut cancel_req, 0, 0x0013);
        put(&mut cancel_req, 4, 36);
        put(&mut cancel_req, 20, ROUTINE_CANCEL_2);
        cancel_req[24..32].copy_from_slice(&NDR);
        put(&mut cancel_req, 32, 1);
        engine.handle_mig(&proc_b, &cancel_req);
        assert!(engine.handle_mig(&proc_a, &post_alpha).deliveries.is_empty());

        // proc_a exits -> beta has 0 subscribers.
        let post_beta = build_mig_cstring_req(ROUTINE_POST_4, 0, "com.test.beta", &[]);
        assert_eq!(engine.handle_mig(&proc_b, &post_beta).deliveries.len(), 1);
        engine.unregister_pid(101);
        assert!(engine.handle_mig(&proc_b, &post_beta).deliveries.is_empty());
        assert_eq!(engine.stats().names, 0);
        assert_eq!(engine.stats().pruned_names, 2);
    }

    #[test]
    fn unsubscribed_posts_do_not_allocate_and_state_survives_cancel() {
        let engine = NativeNotifydEngine::new();
        let proc_a = Process::new(201, 1, 201);

        // Posting 200 unique unsubscribed names allocates zero entries.
        for i in 0..200 {
            let name = format!("com.test.ephemeral.{i}");
            let post_req = build_mig_cstring_req(ROUTINE_POST_4, 0, &name, &[]);
            assert!(engine.handle_mig(&proc_a, &post_req).deliveries.is_empty());
        }
        assert_eq!(engine.stats().names, 0);
        assert_eq!(engine.stats().total_posts, 200);

        // Register, set nonzero state, then cancel -> name is preserved for state.
        let rp = proc_a.ports.construct(0).unwrap();
        let reg_req = build_mig_cstring_req(ROUTINE_REGISTER_CHECK_2, rp, "com.test.stateful", &[9]);
        let reg_reply = engine.handle_mig(&proc_a, &reg_req).reply.unwrap();
        let nid = NativeNotifydEngine::read_u64(&reg_reply, 44).unwrap();
        assert_ne!(nid, 0);

        let mut set_req = vec![0u8; 48];
        put(&mut set_req, 0, 0x1513);
        put(&mut set_req, 4, 48);
        put(&mut set_req, 12, rp);
        put(&mut set_req, 20, ROUTINE_SET_STATE_3);
        set_req[24..32].copy_from_slice(&NDR);
        put(&mut set_req, 32, 9);
        NativeNotifydEngine::write_u64(&mut set_req, 36, 77);
        let _ = engine.handle_mig(&proc_a, &set_req);

        let mut cancel_req = vec![0u8; 36];
        put(&mut cancel_req, 0, 0x0013);
        put(&mut cancel_req, 4, 36);
        put(&mut cancel_req, 20, ROUTINE_CANCEL_2);
        cancel_req[24..32].copy_from_slice(&NDR);
        put(&mut cancel_req, 32, 9);
        engine.handle_mig(&proc_a, &cancel_req);
        assert_eq!(engine.stats().tokens, 0);
        assert_eq!(engine.stats().names, 1);

        // Clearing state back to 0 prunes the unused name.
        let mut clear_req = vec![0u8; 48];
        put(&mut clear_req, 0, 0x0013);
        put(&mut clear_req, 4, 48);
        put(&mut clear_req, 20, ROUTINE_SET_STATE_2);
        clear_req[24..32].copy_from_slice(&NDR);
        NativeNotifydEngine::write_u64(&mut clear_req, 32, nid);
        NativeNotifydEngine::write_u64(&mut clear_req, 40, 0);
        engine.handle_mig(&proc_a, &clear_req);
        assert_eq!(engine.stats().names, 0);
    }

    #[test]
    fn burst_suppression_caps_wakeup_storm_and_updates_generation() {
        let engine = NativeNotifydEngine::new();
        let proc_sub = Process::new(301, 1, 301);

        let rp = proc_sub.ports.construct(0).unwrap();
        let mut gen_req = vec![0u8; 24];
        put(&mut gen_req, 0, 0x1513);
        put(&mut gen_req, 4, 24);
        put(&mut gen_req, 12, rp);
        put(&mut gen_req, 20, ROUTINE_GENERATE_COMMON_PORT);
        assert!(engine.handle_mig(&proc_sub, &gen_req).reply.is_some());

        let reg_req = build_mig_cstring_req(ROUTINE_REGISTER_COMMON_PORT, 0, "com.test.storm", &[5]);
        engine.handle_mig(&proc_sub, &reg_req);

        let post_req = build_mig_cstring_req(ROUTINE_POST_4, 0, "com.test.storm", &[]);
        let mut delivered = 0usize;
        for _ in 0..(MAX_BURST_DELIVERIES_PER_SEC as usize + 50) {
            delivered += engine.handle_mig(&proc_sub, &post_req).deliveries.len();
        }
        assert_eq!(delivered, MAX_BURST_DELIVERIES_PER_SEC as usize);
        let stats = engine.stats();
        assert_eq!(stats.suppressed_posts, 50);
        assert!(engine.summary_line().contains("suppressed=50"));

        // Oversized names (>512 bytes) and empty names are rejected cleanly.
        let huge = "a".repeat(MAX_NOTIFY_NAME_LEN + 8);
        assert!(NativeNotifydEngine::parse_mig_cstring(
            &build_mig_cstring_req(ROUTINE_POST_4, 0, &huge, &[]),
            32
        )
        .is_none());
        assert!(NativeNotifydEngine::parse_mig_cstring(
            &build_mig_cstring_req(ROUTINE_POST_4, 0, "", &[]),
            32
        )
        .is_none());
    }
}
