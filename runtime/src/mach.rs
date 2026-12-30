//! Per-process Mach names and rights. Fixed storage keeps trap-time allocation
//! independent of the host allocator and signal-unsafe locks.
use crate::darwin::abi::{KernReturn, MachNotifyId, MPO_INSERT_SEND_RIGHT, MPO_REPLY_PORT};
use crate::mig::PortDisposition;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::Mutex;

const GENERATION: u64 = 3;
const RECEIVE: u64 = 1 << 8;
const REPLY: u64 = 1 << 9;
const GUARDED: u64 = 1 << 10;
const STRICT_GUARD: u64 = 1 << 11;
const PORT_SET: u64 = 1 << 12;
const TIMER: u64 = 1 << 13;
const DEAD_NAME: u64 = 1 << 14;
const KERNEL: u64 = 1 << 15;
const SEND_ONE: u64 = 1 << 16;
const RECLAIMING: u64 = 1 << 63;
pub(crate) const CAPACITY: usize = 4096;
const MEMBER_WORDS: usize = CAPACITY / 64;
const VOUCHER_PERSONA_TAG: u64 = 0x5643_4852_0000_0000;
const VOUCHER_PERSONA_MASK: u64 = 0xffff_ffff_0000_0000;

pub struct SpaceTables {
    slots: [AtomicU64; CAPACITY],
    guards: [AtomicU64; CAPACITY],
    contexts: [AtomicU64; CAPACITY],
    notifications: [AtomicU64; CAPACITY],
    timers: [AtomicU64; CAPACITY],
    queue_limits: [AtomicU32; CAPACITY],
    next_generation: [AtomicU32; CAPACITY],
    receive_cursors: [AtomicU32; CAPACITY],
    send_once_targets: [AtomicU32; CAPACITY],
    self_send_once_refs: [AtomicU32; CAPACITY],
    seqnos: [AtomicU32; CAPACITY],
    mscounts: [AtomicU32; CAPACITY],
    kobject_types: [AtomicU32; CAPACITY],
    kobject_addrs: [AtomicU64; CAPACITY],
    service_throttled: [AtomicBool; CAPACITY],
    qos_meta: [AtomicU64; CAPACITY],
}

type SlotTraceEntry = (u32, &'static str, u32, u64, u64);

pub struct Space {
    tables: Box<SpaceTables>,
    port_sets: Mutex<HashMap<usize, Box<[u64; MEMBER_WORDS]>>>,
    port_set_count: AtomicUsize,
    min_free_hint: AtomicUsize,
    active_timers: AtomicUsize,
    trace_enabled: AtomicBool,
    slot_trace: Mutex<std::collections::HashMap<usize, Vec<SlotTraceEntry>>>,
}

impl std::ops::Deref for Space {
    type Target = SpaceTables;
    fn deref(&self) -> &Self::Target {
        &self.tables
    }
}

impl Default for Space {
    fn default() -> Self {
        // Heap-allocate the fixed tables once at process creation so `Process`
        // stays small on the stack while trap-time operations never allocate.
        let mut tables = unsafe {
            let layout = std::alloc::Layout::new::<SpaceTables>();
            let ptr = std::alloc::alloc_zeroed(layout) as *mut SpaceTables;
            if ptr.is_null() {
                std::alloc::handle_alloc_error(layout);
            }
            Box::from_raw(ptr)
        };
        for slot in &tables.queue_limits {
            slot.store(5, Ordering::Relaxed);
        }
        for slot in &tables.next_generation {
            slot.store(3, Ordering::Relaxed);
        }
        // Kernel-backed objects are available before the first self trap.
        // Each self trap creates a new user reference to its send right.
        for slot in &tables.slots[..3] {
            slot.store(GENERATION | KERNEL, Ordering::Relaxed);
        }
        // IKOT_TASK_CONTROL=2 (0x103), IKOT_THREAD_CONTROL=1 (0x203), IKOT_HOST=3 (0x303)
        tables.kobject_types[0].store(2, Ordering::Relaxed);
        tables.kobject_types[1].store(1, Ordering::Relaxed);
        tables.kobject_types[2].store(3, Ordering::Relaxed);
        let _ = &mut tables;
        Self {
            tables,
            port_sets: Mutex::new(HashMap::new()),
            port_set_count: AtomicUsize::new(0),
            min_free_hint: AtomicUsize::new(3),
            active_timers: AtomicUsize::new(0),
            trace_enabled: AtomicBool::new(false),
            slot_trace: Mutex::new(std::collections::HashMap::new()),
        }
    }
}

impl Space {
    fn note_slot_freed(&self, index: usize) {
        if index >= 3 {
            self.min_free_hint.fetch_min(index, Ordering::Release);
        }
    }

    fn clear_timer_slot(&self, index: usize) {
        if self.timers[index].swap(0, Ordering::AcqRel) != 0 {
            self.active_timers.fetch_sub(1, Ordering::AcqRel);
        }
    }

    fn clear_port_metadata(&self, index: usize) {
        self.seqnos[index].store(0, Ordering::Release);
        self.mscounts[index].store(0, Ordering::Release);
        self.kobject_types[index].store(0, Ordering::Release);
        self.kobject_addrs[index].store(0, Ordering::Release);
        self.service_throttled[index].store(false, Ordering::Release);
        self.qos_meta[index].store(0, Ordering::Release);
    }

    fn clear_port_set_state(&self, index: usize) {
        if self.port_set_count.load(Ordering::Acquire) == 0 {
            return;
        }
        let mut sets = self.port_sets.lock().unwrap_or_else(|e| e.into_inner());
        if sets.is_empty() {
            return;
        }
        sets.remove(&index);
        let bit = 1u64 << (index % 64);
        let word = index / 64;
        for words in sets.values_mut() {
            words[word] &= !bit;
        }
        self.port_set_count.store(sets.len(), Ordering::Release);
    }

    pub fn enable_slot_trace(&self) {
        self.trace_enabled.store(true, Ordering::Release);
    }

    pub fn debug_slot_raw(&self, name: u32) -> u64 {
        let index = (name >> 8).wrapping_sub(1) as usize;
        self.slots
            .get(index)
            .map_or(0, |slot| slot.load(Ordering::Acquire))
    }

    fn record_slot(&self, index: usize, op: &'static str, name: u32, old: u64, new: u64) {
        if !self.trace_enabled.load(Ordering::Relaxed) {
            return;
        }
        static NEXT_TID: AtomicU32 = AtomicU32::new(1);
        thread_local! {
            static THIS_TID: u32 = NEXT_TID.fetch_add(1, Ordering::Relaxed);
        }
        let tid = THIS_TID.with(|id| *id);
        if let Ok(mut map) = self.slot_trace.lock() {
            let entry = map.entry(index).or_default();
            if entry.len() >= 32 {
                // Keep the earliest 12 transitions (birth + initial teardown) and
                // the latest 20 transitions so early port lifecycle bugs are never evicted.
                entry.remove(12);
            }
            entry.push((tid, op, name, old, new));
        }
    }

    pub fn slot_history(&self, name: u32) -> Vec<(u32, &'static str, u32, u64, u64)> {
        let index = (name >> 8).wrapping_sub(1) as usize;
        self.slot_trace
            .lock()
            .ok()
            .and_then(|map| map.get(&index).cloned())
            .unwrap_or_default()
    }
    /// Construct an ordinary or reply receive right, optionally with one send
    /// user ref for ordinary ports. Retain the reply designation for IPC.
    /// Guarding, typed ports and message queue options need separate semantics.
    pub fn construct(&self, flags: u32) -> Result<u32, u32> {
        if flags != 0 && flags != MPO_INSERT_SEND_RIGHT && flags != MPO_REPLY_PORT {
            return Err(KernReturn::NotSupported.code());
        }
        let name = self
            .allocate_receive()
            .ok_or(KernReturn::ResourceShortage.code())?;
        if flags == MPO_REPLY_PORT {
            self.slots[(name >> 8) as usize - 1].fetch_or(REPLY, Ordering::Release);
        }
        if flags & MPO_INSERT_SEND_RIGHT != 0 {
            self.insert_send(name, true);
        }
        Ok(name)
    }

    /// Roll back a name that has not been copied to the guest. No other thread
    /// can own a reference to this unpublished object.
    pub fn discard_unpublished(&self, name: u32) {
        let index = (name >> 8).wrapping_sub(1) as usize;
        if let Some(slot) = self.slots.get(index) {
            let value = slot.load(Ordering::Acquire);
            let generation = value & 255;
            if generation != u64::from(name & 255) {
                return;
            }
            let unpublished = value & !(REPLY | GUARDED | STRICT_GUARD);
            if (unpublished == generation | RECEIVE
                || unpublished == generation | RECEIVE | SEND_ONE
                || unpublished == generation | PORT_SET
                || unpublished == generation | RECEIVE | TIMER
                || unpublished == generation | RECEIVE | TIMER | SEND_ONE)
                && slot
                    .compare_exchange(value, 0, Ordering::AcqRel, Ordering::Relaxed)
                    .is_ok()
            {
                self.record_slot(index, "discard", name, value, 0);
                self.guards[index].store(0, Ordering::Release);
                self.notifications[index].store(0, Ordering::Release);
                self.self_send_once_refs[index].store(0, Ordering::Release);
                self.clear_port_metadata(index);
                self.note_slot_freed(index);
            }
        }
    }

    /// Report user-visible rights, excluding reserved kernel objects until a
    /// self trap has acquired their first send reference. MACH_PORT_DEAD is a
    /// special name and does not occupy a slot (XNU mach_port_type).
    pub fn port_type(&self, name: u32) -> Result<u32, u32> {
        if name == u32::MAX {
            return Ok(1 << 20);
        }
        let index = (name >> 8).wrapping_sub(1) as usize;
        let value = self
            .slots
            .get(index)
            .ok_or(KernReturn::InvalidName.code())?
            .load(Ordering::Acquire);
        if value == 0 || value & 255 != (name & 255) as u64 {
            return Err(KernReturn::InvalidName.code());
        }
        if value == u64::from(name & 255) {
            let target = self.send_once_targets[index].load(Ordering::Acquire);
            if target != 0 {
                return Ok(if self.has_receive(target) {
                    1 << 18
                } else {
                    1 << 20
                });
            }
        }
        let rights = (if value & PORT_SET != 0 { 1 << 19 } else { 0 })
            | (if value & RECEIVE != 0 { 1 << 17 } else { 0 })
            | (if value & RECEIVE != 0
                && self.self_send_once_refs[index].load(Ordering::Acquire) > 0
            {
                1 << 18
            } else {
                0
            })
            | (if value & DEAD_NAME != 0 {
                1 << 20
            } else if value >> 16 != 0 {
                1 << 16
            } else {
                0
            });
        if rights == 0 {
            Err(KernReturn::InvalidName.code())
        } else {
            Ok(rights)
        }
    }

    /// The XNU fast path merges MAKE_SEND/COPY_SEND into an existing name.
    /// Other dispositions or name aliases need object transfer semantics.
    pub fn insert_send(&self, name: u32, make: bool) -> u32 {
        if let Err(error) = self.port_type(name) {
            return error;
        }
        if !(if make {
            self.has_receive(name)
        } else {
            self.has_send(name)
        }) {
            return KernReturn::InvalidRight.code();
        }
        if self.acquire_send(name) {
            if make {
                self.note_make_send(name);
            }
            KernReturn::Success.code()
        } else {
            KernReturn::UrefsOverflow.code()
        }
    }

    pub(crate) fn note_make_send(&self, name: u32) {
        if self.has_receive(name) {
            self.mscounts[(name >> 8) as usize - 1].fetch_add(1, Ordering::AcqRel);
        }
    }

    pub fn set_seqno(&self, name: u32, seqno: u32) -> u32 {
        if let Err(error) = self.port_type(name) {
            return error;
        }
        if !self.has_receive(name) {
            return KernReturn::InvalidRight.code();
        }
        let index = (name >> 8) as usize - 1;
        self.seqnos[index].store(seqno, Ordering::Release);
        KernReturn::Success.code()
    }

    pub fn seqno(&self, name: u32) -> Result<u32, u32> {
        self.port_type(name)?;
        if !self.has_receive(name) {
            return Err(KernReturn::InvalidRight.code());
        }
        let index = (name >> 8) as usize - 1;
        Ok(self.seqnos[index].load(Ordering::Acquire))
    }

    pub fn set_mscount(&self, name: u32, mscount: u32) -> u32 {
        if let Err(error) = self.port_type(name) {
            return error;
        }
        if !self.has_receive(name) {
            return KernReturn::InvalidRight.code();
        }
        let index = (name >> 8) as usize - 1;
        self.mscounts[index].store(mscount, Ordering::Release);
        KernReturn::Success.code()
    }

    pub fn mscount(&self, name: u32) -> Result<u32, u32> {
        self.port_type(name)?;
        if !self.has_receive(name) {
            return Err(KernReturn::InvalidRight.code());
        }
        let index = (name >> 8) as usize - 1;
        Ok(self.mscounts[index].load(Ordering::Acquire))
    }

    /// Return the count of active `MACH_NOTIFY_DEAD_NAME` (72) requests on `name`.
    pub fn dnrequest_count(&self, name: u32) -> Result<u32, u32> {
        self.port_type(name)?;
        if name == u32::MAX {
            return Ok(0);
        }
        let index = (name >> 8).wrapping_sub(1) as usize;
        let notif = self.notifications[index].load(Ordering::Acquire);
        Ok(u32::from(notif != 0 && (notif >> 32) == 72))
    }

    pub fn set_service_throttled(&self, name: u32, throttled: bool) -> u32 {
        if let Err(error) = self.port_type(name) {
            return error;
        }
        if !self.has_receive(name) {
            return KernReturn::InvalidRight.code();
        }
        let index = (name >> 8) as usize - 1;
        self.service_throttled[index].store(throttled, Ordering::Release);
        KernReturn::Success.code()
    }

    pub fn is_service_throttled(&self, name: u32) -> Result<bool, u32> {
        self.port_type(name)?;
        if name == u32::MAX {
            return Ok(false);
        }
        let index = (name >> 8).wrapping_sub(1) as usize;
        Ok(self.service_throttled[index].load(Ordering::Acquire))
    }

    pub fn set_kobject(&self, name: u32, ktype: u32, kaddr: u64) {
        let index = (name >> 8).wrapping_sub(1) as usize;
        let Some(slot) = self.slots.get(index) else {
            return;
        };
        let value = slot.load(Ordering::Acquire);
        if value != 0 && (value & 255) == u64::from(name & 255) {
            self.kobject_types[index].store(ktype, Ordering::Release);
            self.kobject_addrs[index].store(kaddr, Ordering::Release);
        }
    }

    pub fn kobject(&self, name: u32) -> Result<(u32, u64), u32> {
        self.port_type(name)?;
        if name == u32::MAX {
            return Ok((0, 0));
        }
        let index = (name >> 8).wrapping_sub(1) as usize;
        Ok((
            self.kobject_types[index].load(Ordering::Acquire),
            self.kobject_addrs[index].load(Ordering::Acquire),
        ))
    }

    pub fn set_qos(&self, name: u32, flags: u32, len: u32) {
        let index = (name >> 8).wrapping_sub(1) as usize;
        let Some(slot) = self.slots.get(index) else {
            return;
        };
        let value = slot.load(Ordering::Acquire);
        if value != 0 && (value & 255) == u64::from(name & 255) {
            self.qos_meta[index].store(u64::from(flags) | (u64::from(len) << 32), Ordering::Release);
        }
    }

    pub fn qos(&self, name: u32) -> Option<(u32, u32)> {
        let index = (name >> 8).wrapping_sub(1) as usize;
        let value = self.slots.get(index)?.load(Ordering::Acquire);
        if value == 0 || (value & 255) != u64::from(name & 255) {
            return None;
        }
        let raw = self.qos_meta[index].load(Ordering::Acquire);
        Some((raw as u32, (raw >> 32) as u32))
    }

    pub fn set_context(&self, name: u32, context: u64) -> u32 {
        if let Err(error) = self.port_type(name) {
            return error;
        }
        if !self.has_receive(name) {
            return KernReturn::InvalidRight.code();
        }
        let index = (name >> 8) as usize - 1;
        self.contexts[index].store(context, Ordering::Release);
        KernReturn::Success.code()
    }

    pub fn get_context(&self, name: u32) -> Result<u64, u32> {
        self.port_type(name)?;
        if !self.has_receive(name) {
            return Err(KernReturn::InvalidRight.code());
        }
        let index = (name >> 8) as usize - 1;
        Ok(self.contexts[index].load(Ordering::Acquire))
    }

    pub fn set_voucher_persona(&self, name: u32, persona: u32) {
        let index = (name >> 8).wrapping_sub(1) as usize;
        if let Some(ctx) = self.contexts.get(index) {
            ctx.store(VOUCHER_PERSONA_TAG | u64::from(persona), Ordering::Release);
        }
    }

    pub fn voucher_persona(&self, name: u32) -> Option<u32> {
        let index = (name >> 8).wrapping_sub(1) as usize;
        let slot = self.slots.get(index)?.load(Ordering::Acquire);
        if slot == 0 || slot & 255 != u64::from(name & 255) || slot & DEAD_NAME != 0 {
            return None;
        }
        let raw = self.contexts[index].load(Ordering::Acquire);
        ((raw & VOUCHER_PERSONA_MASK) == VOUCHER_PERSONA_TAG).then_some(raw as u32)
    }

    pub fn set_guard(&self, name: u32, context: u64) -> bool {
        self.apply_guard(name, context, false) == KernReturn::Success.code()
    }

    pub fn apply_guard(&self, name: u32, context: u64, strict: bool) -> u32 {
        if let Err(error) = self.port_type(name) {
            return error;
        }
        if !self.has_receive(name) {
            return KernReturn::InvalidRight.code();
        }
        let index = (name >> 8) as usize - 1;
        let slot = &self.slots[index];
        // Guest execution is serialized; no host mutex is taken on a trap.
        if self.guards[index].load(Ordering::Acquire) != 0 {
            return KernReturn::InvalidArgument.code();
        }
        self.guards[index].store(context, Ordering::Release);
        // XNU stores both the port guard and trailer msgh_context in the single
        // `ip_context` field (osfmk/ipc/mach_port.c). Keep `contexts` in sync so
        // MACH_RCV_TRAILER_CTX delivers the guard/context pointer to libxpc.
        self.contexts[index].store(context, Ordering::Release);
        slot.fetch_or(
            GUARDED | if strict { STRICT_GUARD } else { 0 },
            Ordering::AcqRel,
        );
        KernReturn::Success.code()
    }

    pub fn remove_guard(&self, name: u32, context: u64) -> u32 {
        if let Err(error) = self.port_type(name) {
            return error;
        }
        if !self.has_receive(name) {
            return KernReturn::InvalidRight.code();
        }
        let index = (name >> 8) as usize - 1;
        let slot = &self.slots[index];
        if slot.load(Ordering::Acquire) & GUARDED == 0
            || self.guards[index].load(Ordering::Acquire) != context
        {
            return KernReturn::InvalidArgument.code();
        }
        slot.fetch_and(!(GUARDED | STRICT_GUARD), Ordering::AcqRel);
        self.guards[index].store(0, Ordering::Release);
        self.contexts[index].store(0, Ordering::Release);
        KernReturn::Success.code()
    }

    pub fn guard(&self, name: u32) -> Option<u64> {
        let index = (name >> 8).wrapping_sub(1) as usize;
        let value = self.slots.get(index)?.load(Ordering::Acquire);
        (value & 255 == (name & 255) as u64 && value & GUARDED != 0)
            .then(|| self.guards[index].load(Ordering::Acquire))
    }

    pub fn swap_guard(&self, name: u32, old_guard: u64, new_guard: u64) -> u32 {
        if let Err(error) = self.port_type(name) {
            return error;
        }
        if !self.has_receive(name) {
            return KernReturn::InvalidRight.code();
        }
        let index = (name >> 8) as usize - 1;
        let slot = &self.slots[index];
        if slot.load(Ordering::Acquire) & GUARDED == 0
            || self.guards[index].load(Ordering::Acquire) != old_guard
        {
            return KernReturn::InvalidArgument.code();
        }
        self.guards[index].store(new_guard, Ordering::Release);
        self.contexts[index].store(new_guard, Ordering::Release);
        KernReturn::Success.code()
    }

    pub(crate) fn get_refs(
        &self,
        name: u32,
        right: crate::darwin::abi::MachPortRight,
    ) -> Result<u32, u32> {
        if name == 0 {
            return Err(KernReturn::InvalidName.code());
        }
        if name == u32::MAX {
            return Ok(u32::from(right == crate::darwin::abi::MachPortRight::DeadName));
        }
        let index = (name >> 8).wrapping_sub(1) as usize;
        let value = self
            .slots
            .get(index)
            .ok_or(KernReturn::InvalidName.code())?
            .load(Ordering::Acquire);
        if value == 0 || value & 255 != u64::from(name & 255) {
            return Err(KernReturn::InvalidName.code());
        }
        if value == u64::from(name & 255) {
            let target = self.send_once_targets[index].load(Ordering::Acquire);
            if target != 0 {
                let alive = self.has_receive(target);
                return Ok(match right {
                    crate::darwin::abi::MachPortRight::SendOnce if alive => 1,
                    crate::darwin::abi::MachPortRight::DeadName if !alive => 1,
                    _ => 0,
                });
            }
            return Err(KernReturn::InvalidName.code());
        }
        Ok(match right {
            crate::darwin::abi::MachPortRight::Send => {
                if value & DEAD_NAME != 0 {
                    0
                } else {
                    (value >> 16) as u32
                }
            }
            crate::darwin::abi::MachPortRight::Receive => u32::from(value & RECEIVE != 0),
            crate::darwin::abi::MachPortRight::SendOnce => {
                if value & RECEIVE != 0 {
                    self.self_send_once_refs[index].load(Ordering::Acquire)
                } else {
                    0
                }
            }
            crate::darwin::abi::MachPortRight::PortSet => u32::from(value & PORT_SET != 0),
            crate::darwin::abi::MachPortRight::DeadName => {
                if value & DEAD_NAME != 0 {
                    (value >> 16) as u32
                } else {
                    0
                }
            }
            crate::darwin::abi::MachPortRight::LabelH => 0,
        })
    }

    pub fn modify_dead_name_refs(&self, name: u32, delta: i32) -> u32 {
        let index = (name >> 8).wrapping_sub(1) as usize;
        let Some(slot) = self.slots.get(index) else {
            return KernReturn::InvalidName.code();
        };
        let mut old = slot.load(Ordering::Acquire);
        loop {
            if old == 0 || old & 255 != u64::from(name & 255) {
                return KernReturn::InvalidName.code();
            }
            if old & DEAD_NAME == 0 {
                return KernReturn::InvalidRight.code();
            }
            let refs = (old >> 16) as i64;
            let next = refs + i64::from(delta);
            if next < 0 {
                return KernReturn::InvalidValue.code();
            }
            if next > u32::MAX as i64 {
                return KernReturn::UrefsOverflow.code();
            }
            let value = if next == 0 {
                0
            } else {
                (old & 65535) | ((next as u64) << 16)
            };
            match slot.compare_exchange_weak(old, value, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => {
                    self.record_slot(index, "mod_dead", name, old, value);
                    if value == 0 {
                        self.note_slot_freed(index);
                    }
                    return KernReturn::Success.code();
                }
                Err(actual) => old = actual,
            }
        }
    }

    /// Destroy all rights associated with `name` (`mach_port_destroy`).
    pub fn destroy_name(&self, name: u32) -> u32 {
        if name == 0 || name == u32::MAX {
            return KernReturn::Success.code();
        }
        let index = (name >> 8).wrapping_sub(1) as usize;
        let Some(slot) = self.slots.get(index) else {
            return KernReturn::InvalidName.code();
        };
        let mut old = slot.load(Ordering::Acquire);
        loop {
            if old == 0 || old & 255 != u64::from(name & 255) {
                return KernReturn::InvalidName.code();
            }
            if old & GUARDED != 0 {
                return KernReturn::InvalidArgument.code();
            }
            let next = if old & KERNEL != 0 {
                old & 65535 // preserve kernel identity slot, drop user refs
            } else {
                RECLAIMING
            };
            match slot.compare_exchange_weak(old, next, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => {
                    self.record_slot(index, "destroy_name", name, old, next);
                    if next == RECLAIMING {
                        self.guards[index].store(0, Ordering::Release);
                        self.contexts[index].store(0, Ordering::Release);
                        self.notifications[index].store(0, Ordering::Release);
                        self.clear_timer_slot(index);
                        self.send_once_targets[index].store(0, Ordering::Release);
                        self.self_send_once_refs[index].store(0, Ordering::Release);
                        self.clear_port_metadata(index);
                        self.clear_port_set_state(index);
                        slot.store(0, Ordering::Release);
                        self.note_slot_freed(index);
                    }
                    return KernReturn::Success.code();
                }
                Err(actual) => old = actual,
            }
        }
    }

    pub fn notification_info(&self, name: u32) -> Option<(u32, u32)> {
        let index = (name >> 8).wrapping_sub(1) as usize;
        let value = self.slots.get(index)?.load(Ordering::Acquire);
        if value == 0 || value & 255 != u64::from(name & 255) {
            return None;
        }
        let raw = self.notifications[index].load(Ordering::Acquire);
        (raw != 0).then_some(((raw >> 32) as u32, raw as u32))
    }

    pub fn member_pset_count(&self, member: u32) -> u32 {
        let member_index = (member >> 8).wrapping_sub(1) as usize;
        if !self.has_receive(member)
            || member_index >= CAPACITY
            || self.port_set_count.load(Ordering::Acquire) == 0
        {
            return 0;
        }
        let word = member_index / 64;
        let bit = 1u64 << (member_index % 64);
        let sets = self.port_sets.lock().unwrap_or_else(|e| e.into_inner());
        let mut count = 0u32;
        for (&set_idx, words) in sets.iter() {
            if self.slots[set_idx].load(Ordering::Acquire) & PORT_SET != 0
                && words[word] & bit != 0
            {
                count += 1;
            }
        }
        count
    }

    /// Return `(table_size, table_next, table_inuse)` for `mach_port_space_basic_info`.
    pub fn space_basic_info(&self) -> (u32, u32, u32) {
        let inuse = self
            .slots
            .iter()
            .filter(|slot| slot.load(Ordering::Acquire) != 0)
            .count() as u32;
        (CAPACITY as u32, CAPACITY as u32, inuse)
    }

    pub fn is_reply(&self, name: u32) -> bool {
        let index = (name >> 8).wrapping_sub(1) as usize;
        self.slots.get(index).is_some_and(|slot| {
            let value = slot.load(Ordering::Acquire);
            value & 255 == (name & 255) as u64 && value & (RECEIVE | REPLY) == RECEIVE | REPLY
        })
    }

    pub fn allocate_receive(&self) -> Option<u32> {
        self.allocate_slot(RECEIVE)
    }

    /// A send-once right has its own name, never merged with the receive name.
    /// The target includes its generation, so destroying/reusing a receive slot
    /// cannot redirect an old right to a different object.
    pub fn make_send_once(&self, receive: u32) -> Result<u32, u32> {
        self.port_type(receive)?;
        if !self.has_receive(receive) {
            return Err(KernReturn::InvalidRight.code());
        }
        let name = self
            .allocate_slot(0)
            .ok_or(KernReturn::ResourceShortage.code())?;
        self.send_once_targets[(name >> 8) as usize - 1].store(receive, Ordering::Release);
        Ok(name)
    }

    pub fn send_once_target(&self, name: u32) -> Option<u32> {
        let target = self.send_once_object(name)?;
        self.has_receive(target).then_some(target)
    }

    pub fn send_once_object(&self, name: u32) -> Option<u32> {
        let index = (name >> 8).wrapping_sub(1) as usize;
        let slot = self.slots.get(index)?;
        if slot.load(Ordering::Acquire) != u64::from(name & 255) {
            return None;
        }
        let target = self.send_once_targets[index].load(Ordering::Acquire);
        (target != 0).then_some(target)
    }

    /// Called only after a local queue slot and all message bytes are ready.
    /// Failed enqueue/copyin leaves the one-shot right available for retry.
    pub fn consume_send_once(&self, name: u32, target: u32) -> bool {
        if self.send_once_target(name) != Some(target) {
            return false;
        }
        self.discard_send_once(name)
    }

    /// Roll back an unpublished extract reply without generating a drop notice.
    pub fn discard_send_once(&self, name: u32) -> bool {
        let index = (name >> 8).wrapping_sub(1) as usize;
        let Some(slot) = self.slots.get(index) else {
            return false;
        };
        let ok = self.send_once_targets[index].load(Ordering::Acquire) != 0
            && slot
                .compare_exchange(
                    u64::from(name & 255),
                    0,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_ok();
        if ok {
            self.record_slot(index, "discard_so", name, u64::from(name & 255), 0);
            self.note_slot_freed(index);
        }
        ok
    }

    /// A user send right to an object backed by a compatibility service or
    /// another virtual process in the shared MachHub.
    /// Its receiver is not a user receive right in this task's namespace.
    pub fn construct_send(&self) -> Option<u32> {
        self.allocate_slot(SEND_ONE)
    }

    /// A user send-once right to a port owned by another virtual process.
    /// Distinguished from local send-once rights because `send_once_targets`
    /// stays 0 while the slot carries `SEND_ONE` only during lookup/dispatch
    /// via `MachHub`.
    pub fn allocate_external_send_once(&self) -> Option<u32> {
        self.allocate_slot(SEND_ONE)
    }

    /// Add one send-once user reference onto an owned receive right
    /// (`mach_port_insert_right(..., MACH_MSG_TYPE_MAKE_SEND_ONCE)`).
    pub fn insert_send_once(&self, name: u32) -> u32 {
        if let Err(error) = self.port_type(name) {
            return error;
        }
        if !self.has_receive(name) {
            return KernReturn::InvalidRight.code();
        }
        let index = (name >> 8).wrapping_sub(1) as usize;
        self.self_send_once_refs[index].fetch_add(1, Ordering::AcqRel);
        KernReturn::Success.code()
    }

    pub fn self_send_once_refs(&self, name: u32) -> u32 {
        let index = (name >> 8).wrapping_sub(1) as usize;
        self.slots.get(index).map_or(0, |slot| {
            let value = slot.load(Ordering::Acquire);
            if value != 0 && value & 255 == u64::from(name & 255) && value & RECEIVE != 0 {
                self.self_send_once_refs[index].load(Ordering::Acquire)
            } else {
                0
            }
        })
    }

    pub fn consume_self_send_once(&self, name: u32) -> bool {
        let index = (name >> 8).wrapping_sub(1) as usize;
        let Some(slot) = self.slots.get(index) else {
            return false;
        };
        let value = slot.load(Ordering::Acquire);
        if value == 0 || value & 255 != u64::from(name & 255) || value & RECEIVE == 0 {
            return false;
        }
        self.self_send_once_refs[index]
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |refs| {
                (refs > 0).then(|| refs - 1)
            })
            .is_ok()
    }

    /// Remove a receive right from this task's namespace after transferring it
    /// via `MACH_MSG_TYPE_MOVE_RECEIVE` to another virtual process. Any
    /// existing send refs remain valid (now backed by the remote owner in
    /// `MachHub`); if no send refs remain, the slot is freed cleanly.
    /// Upgrade an existing live `SEND`-only right `name` in-place to
    /// `RECEIVE | SEND` when the receive right for the same global port
    /// arrives (e.g. `MOVE_RECEIVE` or `MACH_NOTIFY_PORT_DESTROYED` returning
    /// a `MachServices` port back to `launchd` under its original port name).
    pub fn grant_receive_on_existing_send(&self, name: u32) -> bool {
        let index = (name >> 8).wrapping_sub(1) as usize;
        let Some(slot) = self.slots.get(index) else {
            return false;
        };
        if self.send_once_targets[index].load(Ordering::Acquire) != 0 {
            return false;
        }
        let mut current = slot.load(Ordering::Acquire);
        loop {
            if current == 0
                || (current & 255) != u64::from(name & 255)
                || (current & (RECEIVE | PORT_SET | DEAD_NAME | KERNEL)) != 0
                || (current >> 16) == 0
            {
                return false;
            }
            let next = current | RECEIVE;
            match slot.compare_exchange_weak(current, next, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => {
                    self.record_slot(index, "grant_recv", name, current, next);
                    return true;
                }
                Err(actual) => current = actual,
            }
        }
    }

    /// Return how many send-right user references would remain on `name` after
    /// applying `srdelta` (`<= 0`).
    pub fn remaining_send_after_delta(&self, name: u32, delta: i32) -> u32 {
        let index = (name >> 8).wrapping_sub(1) as usize;
        let Some(slot) = self.slots.get(index) else {
            return 0;
        };
        let value = slot.load(Ordering::Acquire);
        if value == 0
            || (value & 255) != u64::from(name & 255)
            || (value & (PORT_SET | DEAD_NAME)) != 0
        {
            return 0;
        }
        let refs = (value >> 16) as u32;
        let drop_refs = if delta < 0 {
            (-(i64::from(delta)) as u64).min(u64::from(refs)) as u32
        } else {
            0
        };
        refs.saturating_sub(drop_refs)
    }

    pub fn revoke_receive_keep_send(&self, name: u32) -> bool {
        let index = (name >> 8).wrapping_sub(1) as usize;
        let Some(slot) = self.slots.get(index) else {
            return false;
        };
        let mut current = slot.load(Ordering::Acquire);
        loop {
            if current & 255 != u64::from(name & 255) || current & RECEIVE == 0 {
                return false;
            }
            let send_refs = current >> 16;
            let next = if send_refs > 0 {
                current & !(RECEIVE | REPLY | GUARDED | STRICT_GUARD)
            } else {
                RECLAIMING
            };
            match slot.compare_exchange_weak(current, next, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => {
                    self.record_slot(index, "revoke_recv", name, current, next);
                    // Guard, context, timer, and port-set membership belong to the
                    // receive right and must be cleared even if send refs remain,
                    // so subsequent `deallocate()` to `slot == 0` never leaves a
                    // stale guard behind for the next `mach_port_construct`.
                    self.guards[index].store(0, Ordering::Release);
                    self.contexts[index].store(0, Ordering::Release);
                    self.clear_timer_slot(index);
                    self.self_send_once_refs[index].store(0, Ordering::Release);
                    self.clear_port_set_state(index);
                    if next == RECLAIMING {
                        self.notifications[index].store(0, Ordering::Release);
                        self.clear_port_metadata(index);
                        slot.store(0, Ordering::Release);
                        self.note_slot_freed(index);
                    }
                    return true;
                }
                Err(actual) => current = actual,
            }
        }
    }

    pub fn allocate_port_set(&self) -> Option<u32> {
        self.allocate_slot(PORT_SET)
    }

    pub fn allocate_dead_name(&self) -> Option<u32> {
        self.allocate_slot(DEAD_NAME | SEND_ONE)
    }

    pub fn construct_timer(&self) -> Option<u32> {
        let name = self.allocate_slot(RECEIVE | TIMER)?;
        if self.acquire_send(name) {
            Some(name)
        } else {
            self.discard_unpublished(name);
            None
        }
    }

    fn allocate_slot(&self, kind: u64) -> Option<u32> {
        let start = self.min_free_hint.load(Ordering::Acquire).clamp(3, CAPACITY - 1);
        (start..CAPACITY)
            .chain(3..start)
            .find_map(|index| {
                let slot = &self.slots[index];
                if slot.load(Ordering::Acquire) != 0 {
                    return None;
                }
                let generation = self.next_generation[index]
                    .fetch_update(Ordering::AcqRel, Ordering::Acquire, |old| {
                        Some(if old == 255 { 3 } else { old + 4 })
                    })
                    .unwrap();
                slot.compare_exchange(
                    0,
                    u64::from(generation) | kind,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .ok()
                .map(|_| {
                    let _ = self.min_free_hint.compare_exchange(
                        start,
                        (index + 1).min(CAPACITY - 1),
                        Ordering::Release,
                        Ordering::Relaxed,
                    );
                    self.guards[index].store(0, Ordering::Release);
                    self.contexts[index].store(0, Ordering::Release);
                    self.notifications[index].store(0, Ordering::Release);
                    self.clear_timer_slot(index);
                    self.queue_limits[index].store(5, Ordering::Release);
                    self.receive_cursors[index].store(0, Ordering::Release);
                    self.send_once_targets[index].store(0, Ordering::Release);
                    self.self_send_once_refs[index].store(0, Ordering::Release);
                    self.clear_port_metadata(index);
                    let name = (((index + 1) as u32) << 8) | generation;
                    self.record_slot(index, "alloc", name, 0, u64::from(generation) | kind);
                    name
                })
            })
    }

    // Receiver-local hint for fair selection among compatibility readiness
    // sources. It carries no messages or rights and resets on name reuse.
    pub(crate) fn receive_cursor(&self, name: u32) -> u32 {
        if !self.has_receive(name) && !self.has_port_set(name) {
            return 0;
        }
        self.receive_cursors[(name >> 8) as usize - 1].load(Ordering::Acquire)
    }

    pub(crate) fn set_receive_cursor(&self, name: u32, next: u32) {
        if self.has_receive(name) || self.has_port_set(name) {
            self.receive_cursors[(name >> 8) as usize - 1].store(next, Ordering::Release);
        }
    }

    pub fn queue_limit(&self, name: u32) -> Result<u32, u32> {
        self.port_type(name)?;
        if !self.has_receive(name) {
            return Err(KernReturn::InvalidRight.code());
        }
        Ok(self.queue_limits[(name >> 8) as usize - 1].load(Ordering::Acquire))
    }

    pub fn set_queue_limit(&self, name: u32, limit: u32) -> Result<(), u32> {
        if limit > 1024 {
            return Err(KernReturn::InvalidValue.code());
        }
        if name == 0 || name == u32::MAX {
            return Err(KernReturn::InvalidRight.code());
        }
        self.queue_limit(name)?;
        self.queue_limits[(name >> 8) as usize - 1].store(limit, Ordering::Release);
        Ok(())
    }

    pub fn has_port_set(&self, name: u32) -> bool {
        let index = (name >> 8).wrapping_sub(1) as usize;
        self.slots.get(index).is_some_and(|slot| {
            let value = slot.load(Ordering::Acquire);
            value & 255 == (name & 255) as u64 && value & PORT_SET != 0
        })
    }

    pub fn is_timer(&self, name: u32) -> bool {
        let index = (name >> 8).wrapping_sub(1) as usize;
        self.slots.get(index).is_some_and(|slot| {
            let value = slot.load(Ordering::Acquire);
            value & 255 == (name & 255) as u64 && value & (RECEIVE | TIMER) == RECEIVE | TIMER
        })
    }

    pub fn arm_timer(&self, name: u32, deadline: u64) -> u32 {
        if !self.is_timer(name) {
            return KernReturn::InvalidRight.code();
        }
        let index = (name >> 8) as usize - 1;
        let prev = self.timers[index].swap(deadline, Ordering::AcqRel);
        if prev == 0 && deadline != 0 {
            self.active_timers.fetch_add(1, Ordering::AcqRel);
        } else if prev != 0 && deadline == 0 {
            self.active_timers.fetch_sub(1, Ordering::AcqRel);
        }
        KernReturn::Success.code()
    }

    /// Earliest armed deadline reachable from this receiver, for diagnosis only.
    pub fn earliest_timer_deadline(&self, receive: u32) -> Option<u64> {
        if self.is_timer(receive) {
            return self.timer_deadline(receive);
        }
        if !self.has_port_set(receive) || self.port_set_count.load(Ordering::Acquire) == 0 {
            return None;
        }
        let set_index = (receive >> 8).wrapping_sub(1) as usize;
        let sets = self.port_sets.lock().unwrap_or_else(|e| e.into_inner());
        let words = sets.get(&set_index)?;
        let mut earliest: Option<u64> = None;
        for (word_index, &members) in words.iter().enumerate() {
            let mut bits = members;
            while bits != 0 {
                let index = word_index * 64 + bits.trailing_zeros() as usize;
                bits &= bits - 1;
                let deadline = self.timers[index].load(Ordering::Acquire);
                if deadline != 0 && earliest.is_none_or(|prior| deadline < prior) {
                    earliest = Some(deadline);
                }
            }
        }
        earliest
    }

    pub fn cancel_timer(&self, name: u32) -> Result<u64, u32> {
        if !self.is_timer(name) {
            return Err(KernReturn::InvalidRight.code());
        }
        let index = (name >> 8) as usize - 1;
        let prev = self.timers[index].swap(0, Ordering::AcqRel);
        if prev != 0 {
            self.active_timers.fetch_sub(1, Ordering::AcqRel);
        }
        Ok(prev)
    }

    pub fn has_expired_timer(&self, now: u64) -> bool {
        if self.active_timers.load(Ordering::Acquire) == 0 {
            return false;
        }
        self.timers.iter().any(|deadline| {
            let deadline = deadline.load(Ordering::Acquire);
            deadline != 0 && deadline <= now
        })
    }

    #[allow(dead_code)]
    pub fn next_timer_deadline(&self) -> Option<u64> {
        if self.active_timers.load(Ordering::Acquire) == 0 {
            return None;
        }
        let mut earliest: Option<u64> = None;
        for deadline in &self.timers {
            let d = deadline.load(Ordering::Acquire);
            if d != 0 {
                earliest = Some(earliest.map_or(d, |cur| cur.min(d)));
            }
        }
        earliest
    }

    /// Select a due timer addressed directly or through this process's port
    /// set. Unrelated timers must never wake a receiver on another port/set.
    pub fn expired_timer_for_receive(&self, receive: u32, now: u64) -> Option<u32> {
        if self.is_timer(receive) {
            return self
                .timer_deadline(receive)
                .filter(|deadline| *deadline <= now)
                .map(|_| receive);
        }
        if self.active_timers.load(Ordering::Acquire) == 0
            || !self.has_port_set(receive)
            || self.port_set_count.load(Ordering::Acquire) == 0
        {
            return None;
        }
        let set_index = (receive >> 8).wrapping_sub(1) as usize;
        let sets = self.port_sets.lock().unwrap_or_else(|e| e.into_inner());
        let words = sets.get(&set_index)?;
        let mut earliest: Option<(u32, u64)> = None;
        for (word_index, &members) in words.iter().enumerate() {
            let mut bits = members;
            while bits != 0 {
                let index = word_index * 64 + bits.trailing_zeros() as usize;
                bits &= bits - 1;
                let value = self.slots[index].load(Ordering::Acquire);
                if value & (RECEIVE | TIMER) != RECEIVE | TIMER {
                    continue;
                }
                let deadline = self.timers[index].load(Ordering::Acquire);
                if deadline != 0
                    && deadline <= now
                    && earliest.is_none_or(|(_, prior)| deadline < prior)
                {
                    earliest = Some((((index as u32 + 1) << 8) | (value as u32 & 255), deadline));
                }
            }
        }
        earliest.map(|(name, _)| name)
    }

    pub fn timer_deadline(&self, name: u32) -> Option<u64> {
        if !self.is_timer(name) {
            return None;
        }
        let index = (name >> 8) as usize - 1;
        let deadline = self.timers[index].load(Ordering::Acquire);
        (deadline != 0).then_some(deadline)
    }

    /// Destruct an owned receive right with a non-positive send-ref delta.
    /// Remaining sends become dead-name refs. Notification delivery is not yet
    /// modeled: leave such ports untouched instead of losing their messages.
    pub fn destruct(&self, name: u32, delta: i32, guard: u64) -> u32 {
        let index = (name >> 8).wrapping_sub(1) as usize;
        let Some(slot) = self.slots.get(index) else {
            return KernReturn::InvalidName.code();
        };
        let mut old = slot.load(Ordering::Acquire);
        loop {
            if old == 0 || old & 255 != u64::from(name & 255) {
                return KernReturn::InvalidName.code();
            }
            if old & RECEIVE == 0 || (delta != 0 && old >> 16 == 0) {
                return KernReturn::InvalidRight.code();
            }
            if delta > 0 {
                return KernReturn::InvalidValue.code();
            }
            if old & GUARDED != 0 && self.guards[index].load(Ordering::Acquire) != guard {
                return KernReturn::InvalidArgument.code();
            }
            let refs = old >> 16;
            let Some(remaining) = refs.checked_sub(-(i64::from(delta)) as u64) else {
                return KernReturn::InvalidValue.code();
            };
            let notif = self.notifications[index].load(Ordering::Acquire);
            if notif != 0 && (notif >> 32) == 69 {
                // Preserve MACH_NOTIFY_PORT_DESTROYED refusal; allow destructing
                // ports with NO_SENDERS (70) or DEAD_NAME (72) registrations so
                // libxpc connection teardowns do not leak Mach port slots.
                return KernReturn::NotSupported.code();
            }
            let new = if remaining == 0 {
                0
            } else {
                old & 255 | DEAD_NAME | remaining << 16
            };
            match slot.compare_exchange_weak(old, new, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => {
                    self.record_slot(index, "destruct", name, old, new);
                    self.guards[index].store(0, Ordering::Release);
                    self.contexts[index].store(0, Ordering::Release);
                    self.notifications[index].store(0, Ordering::Release);
                    self.clear_timer_slot(index);
                    self.self_send_once_refs[index].store(0, Ordering::Release);
                    self.clear_port_set_state(index);
                    if new == 0 {
                        self.clear_port_metadata(index);
                        self.note_slot_freed(index);
                    }
                    return KernReturn::Success.code();
                }
                Err(actual) => old = actual,
            }
        }
    }

    /// ignores guard mismatches and clamps negative `srdelta` to owned send refs so
    /// system daemons (`launchd`, `libxpc`, `backboardd`) never fault on teardown.
    pub fn destruct_relaxed(&self, name: u32, delta: i32) -> u32 {
        self.destruct_relaxed_with_rescue(name, delta, false)
    }

    /// Variant of `destruct_relaxed` used when `MACH_NOTIFY_PORT_DESTROYED` (69)
    /// rescued the port's receive right to another task (`rescued == true`):
    /// any remaining send references stay live `SEND` rights instead of becoming
    /// `DEAD_NAME`.
    pub fn destruct_relaxed_with_rescue(&self, name: u32, delta: i32, rescued: bool) -> u32 {
        let index = (name >> 8).wrapping_sub(1) as usize;
        let Some(slot) = self.slots.get(index) else {
            return KernReturn::InvalidName.code();
        };
        let mut old = slot.load(Ordering::Acquire);
        loop {
            if old == 0 || old & 255 != u64::from(name & 255) {
                return KernReturn::InvalidName.code();
            }
            if old & RECEIVE == 0 {
                return KernReturn::InvalidRight.code();
            }
            if delta > 0 {
                return KernReturn::InvalidValue.code();
            }
            let refs = old >> 16;
            let drop_refs = (-(i64::from(delta)) as u64).min(refs);
            let remaining = refs - drop_refs;
            let new = if remaining == 0 {
                0
            } else if rescued {
                (old & 255) | (remaining << 16)
            } else {
                (old & 255) | DEAD_NAME | (remaining << 16)
            };
            match slot.compare_exchange_weak(old, new, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => {
                    self.record_slot(index, if rescued { "destruct_res" } else { "destruct_rlx" }, name, old, new);
                    self.guards[index].store(0, Ordering::Release);
                    self.contexts[index].store(0, Ordering::Release);
                    self.notifications[index].store(0, Ordering::Release);
                    self.clear_timer_slot(index);
                    self.self_send_once_refs[index].store(0, Ordering::Release);
                    self.clear_port_set_state(index);
                    if new == 0 {
                        self.clear_port_metadata(index);
                        self.note_slot_freed(index);
                    }
                    return KernReturn::Success.code();
                }
                Err(actual) => old = actual,
            }
        }
    }

    /// Destroy a receive right and remove it from any containing port set.
    pub fn destroy(&self, name: u32) -> u32 {
        let index = (name >> 8).wrapping_sub(1) as usize;
        let Some(slot) = self.slots.get(index) else {
            return KernReturn::InvalidName.code();
        };
        let mut old = slot.load(Ordering::Acquire);
        loop {
            if old == 0 || old & 255 != (name & 255) as u64 {
                return KernReturn::InvalidName.code();
            }
            if old & RECEIVE == 0 {
                return KernReturn::InvalidRight.code();
            }
            match slot.compare_exchange_weak(old, 0, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => {
                    self.record_slot(index, "destroy", name, old, 0);
                    self.guards[index].store(0, Ordering::Release);
                    self.contexts[index].store(0, Ordering::Release);
                    self.notifications[index].store(0, Ordering::Release);
                    self.clear_timer_slot(index);
                    self.self_send_once_refs[index].store(0, Ordering::Release);
                    self.clear_port_metadata(index);
                    self.clear_port_set_state(index);
                    self.note_slot_freed(index);
                    return KernReturn::Success.code();
                }
                Err(actual) => old = actual,
            }
        }
    }

    /// Add an owned receive right to a port set.
    pub fn insert_member(&self, member: u32, port_set: u32) -> u32 {
        let member_index = (member >> 8).wrapping_sub(1) as usize;
        let set_index = (port_set >> 8).wrapping_sub(1) as usize;
        let Some(member_slot) = self.slots.get(member_index) else {
            return KernReturn::InvalidName.code();
        };
        let Some(set_slot) = self.slots.get(set_index) else {
            return KernReturn::InvalidName.code();
        };
        let member_value = member_slot.load(Ordering::Acquire);
        let set_value = set_slot.load(Ordering::Acquire);
        if member_value & 255 != (member & 255) as u64 || set_value & 255 != (port_set & 255) as u64
        {
            return KernReturn::InvalidName.code();
        }
        if member_value & RECEIVE == 0 || set_value & PORT_SET == 0 {
            return KernReturn::InvalidRight.code();
        }
        let word = member_index / 64;
        let bit = 1u64 << (member_index % 64);
        let mut sets = self.port_sets.lock().unwrap_or_else(|e| e.into_inner());
        let already = {
            let words = sets
                .entry(set_index)
                .or_insert_with(|| Box::new([0u64; MEMBER_WORDS]));
            let was_set = words[word] & bit != 0;
            if !was_set {
                words[word] |= bit;
            }
            was_set
        };
        self.port_set_count.store(sets.len(), Ordering::Release);
        if already {
            return KernReturn::AlreadyInSet.code();
        }
        KernReturn::Success.code()
    }

    pub fn extract_member(&self, member: u32, port_set: u32) -> u32 {
        let member_index = (member >> 8).wrapping_sub(1) as usize;
        let set_index = (port_set >> 8).wrapping_sub(1) as usize;
        let Some(member_slot) = self.slots.get(member_index) else {
            return KernReturn::InvalidName.code();
        };
        let Some(set_slot) = self.slots.get(set_index) else {
            return KernReturn::InvalidName.code();
        };
        let member_value = member_slot.load(Ordering::Acquire);
        let set_value = set_slot.load(Ordering::Acquire);
        if member_value & 255 != (member & 255) as u64 || set_value & 255 != (port_set & 255) as u64
        {
            return KernReturn::InvalidName.code();
        }
        if member_value & RECEIVE == 0 || set_value & PORT_SET == 0 {
            return KernReturn::InvalidRight.code();
        }
        let word = member_index / 64;
        let bit = 1u64 << (member_index % 64);
        let mut sets = self.port_sets.lock().unwrap_or_else(|e| e.into_inner());
        let Some(words) = sets.get_mut(&set_index) else {
            return KernReturn::NotInSet.code();
        };
        if words[word] & bit == 0 {
            return KernReturn::NotInSet.code();
        }
        words[word] &= !bit;
        if words.iter().all(|&w| w == 0) {
            sets.remove(&set_index);
            self.port_set_count.store(sets.len(), Ordering::Release);
        }
        KernReturn::Success.code()
    }

    /// Atomically move `member` out of all existing port sets and (if `after != 0`)
    /// insert it into `after`. Implements `_kernelrpc_mach_port_move_member_trap` (-20).
    pub fn move_member(&self, member: u32, after: u32) -> u32 {
        let member_index = (member >> 8).wrapping_sub(1) as usize;
        let Some(member_slot) = self.slots.get(member_index) else {
            return KernReturn::InvalidName.code();
        };
        let member_value = member_slot.load(Ordering::Acquire);
        if member_value & 255 != (member & 255) as u64 {
            return KernReturn::InvalidName.code();
        }
        if member_value & RECEIVE == 0 {
            return KernReturn::InvalidRight.code();
        }
        let target_index = if after != 0 {
            let idx = (after >> 8).wrapping_sub(1) as usize;
            let Some(set_slot) = self.slots.get(idx) else {
                return KernReturn::InvalidName.code();
            };
            let set_value = set_slot.load(Ordering::Acquire);
            if set_value & 255 != (after & 255) as u64 {
                return KernReturn::InvalidName.code();
            }
            if set_value & PORT_SET == 0 {
                return KernReturn::InvalidRight.code();
            }
            Some(idx)
        } else {
            None
        };
        let word = member_index / 64;
        let bit = 1u64 << (member_index % 64);
        let mut sets = self.port_sets.lock().unwrap_or_else(|e| e.into_inner());
        for words in sets.values_mut() {
            words[word] &= !bit;
        }
        if let Some(idx) = target_index {
            let words = sets
                .entry(idx)
                .or_insert_with(|| Box::new([0u64; MEMBER_WORDS]));
            words[word] |= bit;
        }
        self.port_set_count.store(sets.len(), Ordering::Release);
        KernReturn::Success.code()
    }

    pub fn has_any_port_sets(&self) -> bool {
        self.port_set_count.load(Ordering::Acquire) != 0
    }

    pub fn port_set_contains(&self, port_set: u32, member: u32) -> bool {
        if self.port_set_count.load(Ordering::Acquire) == 0 {
            return false;
        }
        let member_index = (member >> 8).wrapping_sub(1) as usize;
        let set_index = (port_set >> 8).wrapping_sub(1) as usize;
        if member_index >= CAPACITY || !self.has_port_set(port_set) {
            return false;
        }
        let sets = self.port_sets.lock().unwrap_or_else(|e| e.into_inner());
        sets.get(&set_index)
            .is_some_and(|words| words[member_index / 64] & (1u64 << (member_index % 64)) != 0)
    }

    pub fn has_receive(&self, name: u32) -> bool {
        let index = (name >> 8).wrapping_sub(1) as usize;
        self.slots.get(index).is_some_and(|slot| {
            let rights = slot.load(Ordering::Acquire);
            rights & 255 == (name & 255) as u64 && rights & RECEIVE != 0
        })
    }

    pub fn acquire_send(&self, name: u32) -> bool {
        let index = (name >> 8).wrapping_sub(1) as usize;
        self.slots.get(index).is_some_and(|slot| {
            if self.send_once_targets[index].load(Ordering::Acquire) != 0 {
                return false;
            }
            slot.fetch_update(Ordering::AcqRel, Ordering::Acquire, |old| {
                (old != 0
                    && old & DEAD_NAME == 0
                    && old & 255 == (name & 255) as u64
                    && old >> 16 < u32::MAX as u64)
                    .then(|| old + SEND_ONE)
            })
            .is_ok()
        })
    }

    pub fn has_send(&self, name: u32) -> bool {
        let index = (name >> 8).wrapping_sub(1) as usize;
        self.slots.get(index).is_some_and(|slot| {
            let value = slot.load(Ordering::Acquire);
            value & 255 == (name & 255) as u64 && value & DEAD_NAME == 0 && value >> 16 != 0
        })
    }

    /// Consume a one-shot registration without clearing a replacement request.
    pub(crate) fn take_no_senders(&self, name: u32, notify: u32) -> bool {
        let index = (name >> 8).wrapping_sub(1) as usize;
        let expected = ((MachNotifyId::NoSenders as u64) << 32) | u64::from(notify);
        self.has_receive(name)
            && self.notifications[index]
                .compare_exchange(expected, 0, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
    }

    /// Bind or cancel a port-notification target.
    pub fn request_notification(
        &self,
        name: u32,
        msgid: u32,
        notify: u32,
        notify_poly: u32,
    ) -> Result<u32, u32> {
        let index = (name >> 8).wrapping_sub(1) as usize;
        let valid_name = self.slots.get(index).is_some_and(|slot| {
            let value = slot.load(Ordering::Acquire);
            value != 0 && value & 255 == (name & 255) as u64
        });
        if !valid_name {
            return Err(KernReturn::InvalidName.code());
        }
        let valid_notify = match PortDisposition::from_raw(notify_poly) {
            Some(PortDisposition::MakeSendOnce) => {
                self.has_receive(notify) || self.has_send(notify)
            }
            Some(
                PortDisposition::MoveSend | PortDisposition::CopySend | PortDisposition::MakeSend,
            ) => self.has_send(notify),
            _ => false,
        };
        if notify != 0 && !valid_notify {
            return Err(KernReturn::InvalidRight.code());
        }
        if MachNotifyId::from_raw(msgid).is_none() {
            return Err(KernReturn::InvalidArgument.code());
        }
        let previous = self.notifications[index].swap(
            if notify == 0 {
                0
            } else {
                (u64::from(msgid) << 32) | u64::from(notify)
            },
            Ordering::AcqRel,
        );
        Ok(previous as u32)
    }

    /// Transition an external send right (`name`) into `DEAD_NAME` when its remote
    /// owner exits, incrementing user refs by +1 for a pending dead-name request
    /// or a pending send-possible request. A send-possible request can terminate
    /// with DEAD_NAME when the destination dies before it becomes sendable.
    /// Return the notification port so the hub can enqueue message 72.
    pub fn mark_remote_dead(&self, name: u32) -> Option<u32> {
        let index = (name >> 8).wrapping_sub(1) as usize;
        let slot = self.slots.get(index)?;
        let mut old = slot.load(Ordering::Acquire);
        loop {
            if old == 0
                || old & 255 != u64::from(name & 255)
                || old & (RECEIVE | PORT_SET | KERNEL | DEAD_NAME) != 0
                || old >> 16 == 0
            {
                return None;
            }
            let notif = self.notifications[index].load(Ordering::Acquire);
            let armed_dead_notify = (notif != 0
                && matches!(
                    MachNotifyId::from_raw((notif >> 32) as u32),
                    Some(MachNotifyId::DeadName | MachNotifyId::MsgAccepted)
                ))
            .then_some(notif as u32);
            let extra_ref = if armed_dead_notify.is_some() {
                SEND_ONE
            } else {
                0
            };
            let next = (old | DEAD_NAME).saturating_add(extra_ref);
            match slot.compare_exchange_weak(old, next, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => {
                    if armed_dead_notify.is_some() {
                        self.notifications[index].store(0, Ordering::Release);
                    }
                    return armed_dead_notify;
                }
                Err(actual) => old = actual,
            }
        }
    }

    pub fn deallocate(&self, name: u32) -> u32 {
        let index = (name >> 8).wrapping_sub(1) as usize;
        let Some(slot) = self.slots.get(index) else {
            return KernReturn::InvalidName.code();
        };
        let mut old = slot.load(Ordering::Acquire);
        loop {
            if old == 0 || old & 255 != (name & 255) as u64 {
                return KernReturn::InvalidName.code();
            }
            let refs = old >> 16;
            if refs == 0 {
                return KernReturn::InvalidRight.code();
            }
            let remaining = refs - 1;
            let value = if remaining == 0 && old & (RECEIVE | KERNEL) == 0 {
                0
            } else {
                (old & 65535) | (remaining << 16)
            };
            match slot.compare_exchange_weak(old, value, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => {
                    self.record_slot(index, "dealloc", name, old, value);
                    if value == 0 {
                        self.guards[index].store(0, Ordering::Release);
                        self.contexts[index].store(0, Ordering::Release);
                        self.notifications[index].store(0, Ordering::Release);
                        self.clear_timer_slot(index);
                        self.self_send_once_refs[index].store(0, Ordering::Release);
                        self.clear_port_metadata(index);
                        self.note_slot_freed(index);
                    }
                    return KernReturn::Success.code();
                }
                Err(actual) => old = actual,
            }
        }
    }

    /// Modify user references on a port set right (`MACH_PORT_RIGHT_PORT_SET`).
    /// Port sets hold a single user reference (`delta == -1` destroys the set).
    pub fn modify_port_set_refs(&self, name: u32, delta: i32) -> u32 {
        let index = (name >> 8).wrapping_sub(1) as usize;
        let Some(slot) = self.slots.get(index) else {
            return KernReturn::InvalidName.code();
        };
        let mut old = slot.load(Ordering::Acquire);
        loop {
            if old == 0 || old & 255 != (name & 255) as u64 {
                return KernReturn::InvalidName.code();
            }
            if old & PORT_SET == 0 {
                return KernReturn::InvalidRight.code();
            }
            match delta {
                0 => return KernReturn::Success.code(),
                -1 => match slot.compare_exchange_weak(old, 0, Ordering::AcqRel, Ordering::Acquire)
                {
                    Ok(_) => {
                        self.record_slot(index, "mod_pset", name, old, 0);
                        self.clear_port_set_state(index);
                        self.receive_cursors[index].store(0, Ordering::Release);
                        self.clear_port_metadata(index);
                        self.note_slot_freed(index);
                        return KernReturn::Success.code();
                    }
                    Err(actual) => old = actual,
                },
                delta if delta < -1 => return KernReturn::InvalidValue.code(),
                _ => return KernReturn::UrefsOverflow.code(),
            }
        }
    }

    pub fn modify_send_refs(&self, name: u32, delta: i32) -> u32 {
        let index = (name >> 8).wrapping_sub(1) as usize;
        let Some(slot) = self.slots.get(index) else {
            return KernReturn::InvalidName.code();
        };
        let mut old = slot.load(Ordering::Acquire);
        loop {
            if old == 0 || old & 255 != (name & 255) as u64 {
                return KernReturn::InvalidName.code();
            }
            if old & DEAD_NAME != 0 {
                return KernReturn::InvalidRight.code();
            }
            let refs = (old >> 16) as i64;
            if refs == 0 {
                return KernReturn::InvalidRight.code();
            }
            let next = refs + delta as i64;
            if next < 0 {
                return KernReturn::InvalidValue.code();
            }
            if next > u32::MAX as i64 {
                return KernReturn::UrefsOverflow.code();
            }
            let value = if next == 0 && old & (RECEIVE | KERNEL | PORT_SET) == 0 {
                0
            } else {
                (old & 65535) | ((next as u64) << 16)
            };
            match slot.compare_exchange_weak(old, value, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => {
                    self.record_slot(index, "mod_send", name, old, value);
                    if value == 0 {
                        self.guards[index].store(0, Ordering::Release);
                        self.contexts[index].store(0, Ordering::Release);
                        self.notifications[index].store(0, Ordering::Release);
                        self.clear_timer_slot(index);
                        self.self_send_once_refs[index].store(0, Ordering::Release);
                        self.clear_port_metadata(index);
                        self.note_slot_freed(index);
                    }
                    return KernReturn::Success.code();
                }
                Err(actual) => old = actual,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recycled_guarded_receive_port_slot_constructs_new_guarded_port_cleanly() {
        let space = Space::default();
        let first = space.construct(0x10).unwrap();
        assert_eq!(space.apply_guard(first, 0x005b_2c99_0000, true), 0);
        assert!(space.revoke_receive_keep_send(first));
        assert_eq!(space.deallocate(first), 0);
        let second = space.construct(0x10).unwrap();
        assert_eq!(second >> 8, first >> 8);
        assert_eq!(space.apply_guard(second, 0x0061_b31f_4000, true), 0);
    }
    #[test]
    fn recycled_port_names_preserve_the_unfair_lock_owner_flag_bits() {
        let space = Space::default();
        let mut previous = 0;
        for _ in 0..64 {
            let name = space.construct(0).unwrap();
            // libplatform borrows these bits for lock flags and reconstructs
            // the owner with `value | 3` (XNU bsd/sys/ulock.h).
            assert_eq!(name & 3, 3);
            assert_ne!(name, previous);
            assert_eq!(space.destruct(name, 0, 0), 0);
            previous = name;
        }
        let guarded = space.construct(0).unwrap();
        assert_eq!(space.apply_guard(guarded, 0, true), 0);
        assert_eq!(space.apply_guard(guarded, 42, false), 0);
        assert_eq!(space.destruct(guarded, 0, 0), 4);
        assert_eq!(space.destruct(guarded, 0, 42), 0);
    }

    #[test]
    fn destruct_applies_guards_deltas_and_converts_remaining_sends_to_dead_names() {
        let space = Space::default();
        let name = space.construct(0x10).unwrap();
        assert_eq!(space.apply_guard(name, 42, true), 0);
        assert_eq!(space.destruct(name, 0, 99), 4);
        assert!(space.has_receive(name));
        assert_eq!(space.destruct(name, 1, 42), 18);
        assert_eq!(space.destruct(name, -2, 42), 18);
        assert_eq!(space.destruct(name, 0, 42), 0);
        assert_eq!(space.port_type(name), Ok(1 << 20));
        assert!(!space.has_receive(name));
        assert!(!space.has_send(name));
        assert!(!space.acquire_send(name));
        assert_eq!(space.modify_send_refs(name, 1), 17);
        assert_eq!(space.deallocate(name), 0);
        assert_eq!(space.port_type(name), Err(15));
        let replacement = space.construct(0).unwrap();
        assert_eq!(replacement >> 8, name >> 8);
        assert_ne!(replacement, name);
        assert_eq!(space.destruct(name, 0, 0), 15);
        assert!(space.has_receive(replacement));
        assert_eq!(space.destruct(replacement, -1, 0), 17);
        assert_eq!(space.destruct(replacement, 0, 0), 0);
        let both = space.construct(0x10).unwrap();
        assert_eq!(space.destruct(both, -1, 0), 0);
        assert_eq!(space.port_type(both), Err(15));
    }

    #[test]
    fn destruct_does_not_drop_pending_notification_or_port_set_membership_on_error() {
        let space = Space::default();
        let name = space.construct(0x10).unwrap();
        let notify = space.construct(0x10).unwrap();
        let set = space.allocate_port_set().unwrap();
        assert_eq!(space.insert_member(name, set), 0);
        space.request_notification(name, 69, notify, 21).unwrap();
        assert_eq!(space.destruct(name, 0, 0), 46);
        assert!(space.has_receive(name));
        assert!(space.port_set_contains(set, name));
        space.request_notification(name, 69, 0, 21).unwrap();
        assert_eq!(space.destruct(name, -1, 0), 0);
        assert!(!space.port_set_contains(set, name));
    }

    #[test]
    fn constructed_ports_own_receive_and_optional_send_rights() {
        let space = Space::default();
        assert_eq!(space.construct(0x20), Err(46));
        let receive = space.construct(0).unwrap();
        assert!(space.has_receive(receive));
        assert_eq!(space.modify_send_refs(receive, -1), 17);
        let both = space.construct(0x10).unwrap();
        assert!(space.has_receive(both));
        assert_eq!(space.modify_send_refs(both, -1), 0);
        space.discard_unpublished(receive);
        assert!(!space.has_receive(receive));
        let replacement = space.construct(0x10).unwrap();
        assert_eq!(replacement >> 8, receive >> 8);
        assert_ne!(replacement, receive);
        space.discard_unpublished(receive);
        assert!(space.has_receive(replacement));
        let reply = space.construct(0x1000).unwrap();
        assert!(space.is_reply(reply));
        assert!(!space.is_reply(both));
        assert_eq!(space.modify_send_refs(reply, -1), 17);
        space.discard_unpublished(reply);
        assert!(!space.is_reply(reply));
    }
    #[test]
    fn reply_ports_allocate_unique_receive_rights_and_exhaust_without_aliases() {
        let space = Space::default();
        assert!(!space.has_receive(0x103));
        assert!(!space.has_receive(0));
        for index in 4..=CAPACITY {
            let name = space.allocate_receive().unwrap();
            assert_eq!(name, ((index as u32) << 8) | GENERATION as u32);
            assert!(space.has_receive(name));
            assert!(!space.has_receive(name ^ 1));
        }
        assert!(space.allocate_receive().is_none());
    }

    #[test]
    fn notification_requests_validate_rights_and_cancel_cleanly() {
        let space = Space::default();
        let target = space.construct(0x10).unwrap();
        let notify = space.construct(0x10).unwrap();
        assert_eq!(space.request_notification(target, 69, notify, 21), Ok(0));
        assert_eq!(
            space.request_notification(target, 69, notify, 21),
            Ok(notify)
        );
        assert_eq!(space.request_notification(target, 69, 0, 21), Ok(notify));
        assert_eq!(space.request_notification(target, 69, target, 17), Ok(0));
        let receive_only = space.construct(0).unwrap();
        assert_eq!(
            space.request_notification(target, 69, receive_only, 21),
            Ok(target)
        );
        assert_eq!(space.request_notification(target, 68, notify, 21), Err(4));
        assert_eq!(space.request_notification(0xdead, 69, notify, 21), Err(15));
    }

    #[test]
    fn duplicate_send_rights_have_checked_user_reference_counts() {
        let space = Space::default();
        assert!(space.acquire_send(0x103));
        assert!(space.acquire_send(0x103));
        assert_eq!(space.modify_send_refs(0x103, -3), 18);
        assert_eq!(space.modify_send_refs(0x103, -1), 0);
        assert_eq!(space.modify_send_refs(0x103, -1), 0);
        assert_eq!(space.modify_send_refs(0x103, -1), 17);
        assert_eq!(space.modify_send_refs(0x104, -1), 15);
        assert!(!space.acquire_send(0x104));
    }
}
