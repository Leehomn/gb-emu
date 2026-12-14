use gba_cpu::{Bus, SioPeer};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

const CNT: u32 = 0x0400_0128;
const DATA: u32 = CNT + 2;
const RCNT: u32 = 0x0400_0134;
const IF: u32 = 0x0400_0202;

#[test]
fn gp_pin_masks_and_inactive_si_controllers() {
    let mut b = Bus::new(&[]);
    for (write, read) in [
        (0xffff, 0xc1fc),
        (0xbfff, 0x81ff),
        (0x80f0, 0x80f0),
        (0x805f, 0x8055),
    ] {
        b.write_half(RCNT, write).unwrap();
        assert_eq!(b.read_half(RCNT), Ok(read));
    }
    b.write_half(CNT, 0x4083).unwrap();
    b.advance(512).unwrap();
    assert_eq!(b.read_half(IF), Ok(0));
}

#[test]
fn gp_si_falling_edge_requires_input_and_enable() {
    let mut b = Bus::new(&[]);
    for (control, irq) in [(0x8000, 0), (0x8140, 0), (0x8100, 128)] {
        b.write_half(RCNT, control | 4).unwrap();
        assert_eq!(b.read_half(IF), Ok(0));
        b.write_half(RCNT, control).unwrap();
        assert_eq!(b.read_half(IF), Ok(irq));
    }
}

#[test]
fn uart_loopback_timing_and_status_edges() {
    for (rate, period) in [1747, 437, 291, 146].into_iter().enumerate() {
        let mut b = Bus::new(&[]);
        b.write_half(CNT, 0xfcf0 | rate as u16).unwrap();
        assert_eq!(b.read_half(CNT), Ok(0x7ca0 | rate as u16));
        b.write_byte(DATA, 0xab).unwrap();
        assert_eq!(b.read_half(IF), Ok(128));
        b.write_half(IF, 128).unwrap();
        b.advance(8 * period - 1).unwrap();
        assert_eq!(b.read_half(CNT).unwrap() & 0x70, 0x30);
        b.advance(1).unwrap();
        assert_eq!(b.read_half(CNT).unwrap() & 0x70, 0);
        assert_eq!(b.read_half(IF), Ok(0));
        assert_eq!(b.read_half(DATA), Ok(0xab));
        assert_eq!(b.read_half(IF), Ok(128));
        assert_eq!(b.read_half(DATA), Ok(0));
    }
}

#[test]
fn uart_disabled_latch_and_fifo_byte_access() {
    let mut b = Bus::new(&[]);
    b.write_half(CNT, 0x3103).unwrap();
    b.write_half(DATA, 0xff).unwrap();
    b.write_half(CNT, 0x3d03).unwrap();
    b.advance(7 * 146).unwrap();
    b.write_byte(DATA, 0x45).unwrap();
    b.write_byte(DATA + 1, 0xff).unwrap();
    b.advance(7 * 146).unwrap();
    assert_eq!(b.read_byte(DATA + 1), Ok(0));
    assert_eq!(b.read_byte(DATA), Ok(0x7f));
    assert_eq!(b.read_byte(DATA), Ok(0x45));
    assert_eq!(b.read_byte(DATA), Ok(0));
}

struct Wire(Arc<Mutex<VecDeque<bool>>>);
impl SioPeer for Wire {
    fn exchange_bit(&mut self, bit: bool) -> bool {
        self.0.lock().unwrap().push_back(bit);
        false
    }
    fn receive_bit(&mut self) -> Option<bool> {
        self.0.lock().unwrap().pop_front()
    }
}

#[test]
fn uart_two_stations_receive_without_dummy_transmit() {
    let wire = Arc::new(Mutex::new(VecDeque::new()));
    let (mut a, mut b) = (Bus::new(&[]), Bus::new(&[]));
    a.set_sio_peer(Some(Box::new(Wire(wire.clone()))));
    b.set_sio_peer(Some(Box::new(Wire(wire))));
    a.write_half(CNT, 0x3483).unwrap();
    b.write_half(CNT, 0x3883).unwrap();
    a.write_half(DATA, 0xab).unwrap();
    a.advance(146 * 8).unwrap();
    b.advance(146 * 8).unwrap();
    assert_eq!(b.read_byte(DATA), Ok(0xab));
}

#[test]
fn gp_interrupt_from_peer_and_mode_switch_cancels_transfer() {
    struct Pin(bool);
    impl SioPeer for Pin {
        fn exchange_bit(&mut self, _: bool) -> bool {
            let level = self.0;
            self.0 = false;
            level
        }
    }
    let mut b = Bus::new(&[]);
    b.write_half(CNT, 0x4083).unwrap();
    b.advance(7).unwrap();
    b.write_half(RCNT, 0x8100).unwrap();
    b.set_sio_peer(Some(Box::new(Pin(true))));
    b.advance(1).unwrap();
    assert_eq!(b.read_half(RCNT), Ok(0x8104));
    b.advance(1).unwrap();
    assert_eq!(b.read_half(RCNT), Ok(0x8100));
    assert_eq!(b.read_half(IF), Ok(128));
    b.write_half(IF, 128).unwrap();
    b.write_half(RCNT, 0).unwrap();
    b.advance(64).unwrap();
    assert_eq!(b.read_half(IF), Ok(0));
    assert_eq!(b.read_half(CNT).unwrap() & 128, 0);
}

#[test]
fn uart_to_normal_starts_a_fresh_word() {
    let mut b = Bus::new(&[]);
    b.write_half(CNT, 0x7483).unwrap();
    b.write_byte(DATA, 3).unwrap();
    b.advance(146).unwrap();
    b.write_half(IF, 128).unwrap();
    b.write_half(CNT, 0x5083).unwrap();
    b.advance(32 * 8 + 1).unwrap();
    assert_eq!(b.read_half(IF), Ok(0));
    b.advance(1).unwrap();
    assert_eq!(b.read_half(IF), Ok(128));
    assert_eq!(b.read_half(CNT), Ok(0x5003));
}
