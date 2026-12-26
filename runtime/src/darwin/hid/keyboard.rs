//! Consumer button, hardware key, and ringer-switch HID events.

use super::{HidEventHeader, HidUsage, HidWirePacket};

/// Consumer control usage pair (`0x0C / 0x01`).
pub const USAGE_CONSUMER_CONTROL: HidUsage = HidUsage::new(0x0C, 0x01);
/// Telephony phone usage pair (`0x0B / 0x01`).
pub const USAGE_TELEPHONY_PHONE: HidUsage = HidUsage::new(0x0B, 0x01);
/// Ringer mute switch usage (`0x0B / 0x2E`).
pub const USAGE_RINGER: u32 = 0x2E;

/// `kIOHIDEventTypeKeyboard`
pub const EVENT_TYPE_KEYBOARD: u32 = 3;

/// 32-byte `IOHIDKeyboardEventData` payload.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct HidKeyboardEventData {
    pub size: u32,
    pub event_type: u32,
    pub options: u32,
    pub depth: u8,
    pub reserved: [u8; 3],
    pub usage_page: u16,
    pub usage: u16,
    pub down: u32,
    pub flags: u32,
    pub press_count: u32,
}

/// 60-byte keyboard/button queue element.
#[repr(C, packed)]
#[derive(Clone, Copy, Debug, Default)]
pub struct HidKeyboardElement {
    pub h: HidEventHeader,
    pub e: HidKeyboardEventData,
}

const _: [(); 32] = [(); std::mem::size_of::<HidKeyboardEventData>()];
const _: [(); 60] = [(); std::mem::size_of::<HidKeyboardElement>()];

unsafe impl HidWirePacket for HidKeyboardElement {}

/// Build a 60-byte [`HidKeyboardElement`] for a button press/release or switch toggle.
/// Note: offset +28 in Apple's `IOHIDKeyboardEventData` is `longPress` (must be `0` for
/// normal press/release events so `backboardd` / `Carousel` multi-click and long-press
/// timers run cleanly instead of treating every event as already long-pressed).
#[inline]
pub fn build_element(
    timestamp: u64,
    sender: u64,
    usage_page: u32,
    usage: u32,
    down: bool,
) -> HidKeyboardElement {
    HidKeyboardElement {
        h: HidEventHeader::new(timestamp, sender, 1),
        e: HidKeyboardEventData {
            size: std::mem::size_of::<HidKeyboardEventData>() as u32,
            event_type: EVENT_TYPE_KEYBOARD,
            options: 0,
            depth: 0,
            reserved: [0; 3],
            usage_page: usage_page as u16,
            usage: usage as u16,
            down: u32::from(down),
            flags: 0,
            press_count: 0,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_button_event_layout() {
        let el = build_element(77, 3, USAGE_TELEPHONY_PHONE.page, USAGE_RINGER, true);
        assert_eq!(el.as_wire_bytes().len(), 60);
        let usage_page = el.e.usage_page;
        let usage = el.e.usage;
        let down = el.e.down;
        assert_eq!(usage_page, 0x0B);
        assert_eq!(usage, 0x2E);
        assert_eq!(down, 1);
    }
}
