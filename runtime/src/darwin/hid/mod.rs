//! Modular IOHID event wire definitions and sensor packet builders.
//!
//! Each physical or fused sensor lives in its own submodule with:
//! - Strong [`HidUsage`] identity constants (usage page + usage)
//! - `#[repr(C)]` / `#[repr(C, packed)]` wire layouts with compile-time size checks
//! - Safe zero-copy byte serialization via [`HidWirePacket`]
//! - Pure packet builders that can be unit-tested without guest memory

pub mod accelerometer;
pub mod device_motion;
pub mod digitizer;
pub mod gyroscope;
pub mod hinge;
pub mod keyboard;
pub mod orientation;
pub mod scroll;

pub use device_motion::{DeviceMotionReport, HidDeviceMotionEvent};
pub use digitizer::{HidDigitizerElement, HidDigitizerEventData};
pub use keyboard::{HidKeyboardElement, HidKeyboardEventData};
pub use orientation::{HidOrientationElement, HidOrientationEventData, HidOrientationHostPacket};
pub use scroll::{HidScrollElement, HidScrollEventData};

/// Strongly typed HID `(usage_page, usage)` identifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct HidUsage {
    pub page: u32,
    pub usage: u32,
}

impl HidUsage {
    pub const fn new(page: u32, usage: u32) -> Self {
        Self { page, usage }
    }

    #[inline]
    pub const fn matches(self, page: u32, usage: u32) -> bool {
        self.page == page && self.usage == usage
    }
}

/// Shared 28-byte header prepended to every `IOHIDEventCreateWithBytes` queue element.
#[repr(C, packed)]
#[derive(Clone, Copy, Debug, Default)]
pub struct HidEventHeader {
    pub timestamp: u64,
    pub sender: u64,
    pub options: u32,
    pub attribute_length: u32,
    pub event_count: u32,
}

impl HidEventHeader {
    #[inline]
    pub const fn new(timestamp: u64, sender: u64, event_count: u32) -> Self {
        Self {
            timestamp,
            sender,
            options: 0,
            attribute_length: 0,
            event_count,
        }
    }

    #[inline]
    pub const fn with_options(mut self, options: u32) -> Self {
        self.options = options;
        self
    }
}

const _: [(); 28] = [(); std::mem::size_of::<HidEventHeader>()];

/// Shared 40-byte payload for 3-axis Apple vendor motion sensors (accelerometer / gyroscope).
#[repr(C, packed)]
#[derive(Clone, Copy, Debug, Default)]
pub struct HidMotionEventData {
    pub size: u32,
    pub event_type: u32,
    pub options: u32,
    pub depth: u8,
    pub reserved: [u8; 3],
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub motion_type: u32,
    pub motion_subtype: u32,
    pub sequence: u32,
}

/// Shared 68-byte queue element for 3-axis motion sensors.
#[repr(C, packed)]
#[derive(Clone, Copy, Debug, Default)]
pub struct HidMotionElement {
    pub h: HidEventHeader,
    pub e: HidMotionEventData,
}

const _: [(); 40] = [(); std::mem::size_of::<HidMotionEventData>()];
const _: [(); 68] = [(); std::mem::size_of::<HidMotionElement>()];

/// Convert a floating-point sensor reading to Apple HID signed 16.16 fixed-point format.
#[inline]
pub fn to_q16_16(v: f64) -> i32 {
    (v.clamp(-32767.0, 32767.0) * 65536.0) as i32
}

/// Marker trait for plain-old-data `#[repr(C)]` HID wire packets that have no padding
/// invariants violated by reading their raw bytes.
///
/// # Safety
/// Implementors must be `#[repr(C)]` or `#[repr(C, packed)]`, `Copy`, and contain only
/// initialized scalar/array fields (no pointers, references, or `bool`s).
pub unsafe trait HidWirePacket: Copy + Sized {
    /// Zero-copy view of the packet's wire representation.
    #[inline]
    fn as_wire_bytes(&self) -> &[u8] {
        // SAFETY: guaranteed by the `HidWirePacket` trait contract.
        unsafe {
            std::slice::from_raw_parts(
                (self as *const Self).cast::<u8>(),
                std::mem::size_of::<Self>(),
            )
        }
    }
}

unsafe impl HidWirePacket for HidMotionElement {}
