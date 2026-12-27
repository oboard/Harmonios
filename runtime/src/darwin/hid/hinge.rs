//! Built-in hinge sensor. Wire format matches IOHIDEventCreateHingeAngleEvent.
use super::{HidEventHeader, HidUsage, HidWirePacket};

pub const USAGE: HidUsage = HidUsage::new(0x20, 0xe4);
pub const EVENT_TYPE: u32 = 44;

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct HingeEvent {
    header: HidEventHeader,
    size: u32,
    kind: u32,
    options: u32,
    depth_and_reserved: u32,
    angle: f64,
    mechanical_angle: f64,
    velocity: f64,
    state: u8,
    reserved: [u8; 7],
}

const _: [(); 76] = [(); std::mem::size_of::<HingeEvent>()];
unsafe impl HidWirePacket for HingeEvent {}

pub fn sample(timestamp: u64, sender: u64, angle: f64, velocity: f64) -> HingeEvent {
    HingeEvent {
        header: HidEventHeader::new(timestamp, sender, 1),
        size: 48,
        kind: EVENT_TYPE,
        options: 0,
        depth_and_reserved: 0,
        angle,
        mechanical_angle: angle,
        velocity,
        state: if angle <= 1.0 { 1 } else { 2 },
        reserved: [0; 7],
    }
}

#[test]
fn hinge_packet_matches_iokit_layout() {
    let p = sample(12345, 42, 90.0, -12.5);
    let b = p.as_wire_bytes();
    assert_eq!(&b[28..36], &[48, 0, 0, 0, 44, 0, 0, 0]);
    assert_eq!(&b[44..52], &90.0_f64.to_le_bytes());
    assert_eq!(&b[52..60], &90.0_f64.to_le_bytes());
    assert_eq!(&b[60..68], &(-12.5_f64).to_le_bytes());
    assert_eq!(b[68], 2);
    assert_eq!(sample(0, 0, 0.0, 0.0).as_wire_bytes()[68], 1);
}
