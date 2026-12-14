use gba_cpu::{Bus, LinkPhase, LinkState, SioPeer};

#[test]
fn peer_replaces_loopback_at_each_clock_edge() {
    struct Inverter;
    impl SioPeer for Inverter {
        fn exchange_bit(&mut self, outgoing: bool) -> bool {
            !outgoing
        }
    }

    let mut bus = Bus::new(&[]);
    bus.set_sio_peer(Some(Box::new(Inverter)));
    bus.write_byte(0x0400_012a, 0x81).unwrap();
    bus.write_half(0x0400_0128, 0x83).unwrap();
    bus.advance(9).unwrap();
    assert_eq!(bus.read_byte(0x0400_012a), Ok(0x81));
    bus.advance(1).unwrap();
    assert_eq!(bus.read_byte(0x0400_012a), Ok(2));
    bus.advance(56).unwrap();
    assert_eq!(bus.read_byte(0x0400_012a), Ok(0x7e));
}

#[test]
fn round_visits_each_connected_slot_from_the_master() {
    for (connected, order) in [(15, &[0, 1, 2, 3][..]), (13, &[2, 3, 0][..])] {
        let mut link = LinkState {
            connected,
            master: order[0],
            ..LinkState::default()
        };
        assert!(link.start());
        assert_eq!(link.phase, LinkPhase::Handshake);
        assert!(!link.start());
        link.link_tick();
        for &slot in order {
            for bit in 0..16 {
                assert_eq!(
                    (link.phase, link.slot_index, link.bit_index),
                    (LinkPhase::Transfer, slot, bit)
                );
                link.link_tick();
            }
        }
        assert_eq!(link.phase, LinkPhase::Idle);
        assert!(link.start());
    }
}

const SLOT: u32 = 0x0400_0120;
const CNT: u32 = 0x0400_0128;
const SEND: u32 = 0x0400_012a;
const RCNT: u32 = 0x0400_0134;
const IF: u32 = 0x0400_0202;

fn stations(n: usize) -> Vec<Bus> {
    let mut buses: Vec<_> = (0..n).map(|_| Bus::new(&[])).collect();
    gba_cpu::LinkCable::connect(&mut buses.iter_mut().collect::<Vec<_>>()).unwrap();
    buses
}

#[test]
fn mode_select_banks_data_and_protects_receive_slots() {
    let mut bus = Bus::new(&[]);
    bus.write_half(CNT, 0x1000).unwrap();
    bus.write_word(SLOT, 0xaabbccdd).unwrap();
    bus.write_half(SEND, 0x42).unwrap();
    bus.write_half(CNT, 0x2000).unwrap();
    bus.write_half(RCNT, 0x4000).unwrap();
    bus.write_half(SEND, 0x9876).unwrap();
    bus.write_word(SLOT, 0).unwrap();
    assert_eq!(bus.read_word(SLOT), Ok(0));
    bus.write_byte(RCNT + 1, 0x80).unwrap();
    assert_eq!(bus.read_word(SLOT), Ok(0));
    assert_eq!(bus.read_half(SEND), Ok(0x42));
    bus.write_half(RCNT, 0).unwrap();
    assert_eq!(bus.read_half(SEND), Ok(0x9876));
    bus.write_half(CNT, 0x1000).unwrap();
    assert_eq!(bus.read_word(SLOT), Ok(0xaabbccdd));
    bus.write_half(CNT, 0x3000).unwrap();
    assert_eq!(bus.read_half(SEND), Ok(0x42));
}

#[test]
fn handshake_failure_retry_and_slave_reply() {
    let mut b = stations(2);
    b[0].write_half(CNT, 0x6080).unwrap();
    assert_eq!(b[0].read_half(CNT), Ok(0x6040));
    b[1].write_half(CNT, 0x20fc).unwrap();
    assert_eq!(b[1].read_half(CNT), Ok(0x205c));
    b[1].write_byte(SEND, 0xa5).unwrap();
    b[0].write_byte(SEND, 0x5a).unwrap();
    b[0].write_half(CNT, 0x6080).unwrap();
    assert_eq!(b[1].read_half(CNT), Ok(0x209c));
    b[1].advance(100).unwrap();
    assert_eq!(b[0].read_half(SLOT), Ok(0xffff));
    b[0].advance(33).unwrap();
    for bus in &b {
        assert_eq!(bus.read_word(SLOT), Ok(0x00a5005a));
        assert_eq!(bus.read_word(SLOT + 4), Ok(u32::MAX));
    }
    assert_eq!(b[0].read_half(IF), Ok(0x80));
    assert_eq!(b[1].read_half(IF), Ok(0));
}

#[test]
fn two_station_word_over_two_rounds() {
    let mut b = stations(2);
    b[1].write_half(CNT, 0x2000).unwrap();
    b[0].write_half(CNT, 0x2000).unwrap();
    let mut word = 0u32;
    for half in [0xaabb, 0xccdd] {
        b[0].write_half(SEND, half).unwrap();
        b[0].write_half(CNT, 0x2080).unwrap();
        b[0].advance(33).unwrap();
        word = word << 16 | u32::from(b[1].read_half(SLOT).unwrap());
    }
    assert_eq!(word, 0xaabbccdd);
}

#[test]
fn four_station_slots_and_simultaneous_irq() {
    let mut b = stations(4);
    let words = [0x1357, 0x2468, 0xabcd, 0x8001];
    for (bus, word) in b.iter_mut().zip(words) {
        bus.write_half(CNT, 0x6000).unwrap();
        bus.write_half(SEND, word).unwrap();
    }
    b[0].write_half(CNT, 0x6080).unwrap();
    b[0].advance(1).unwrap();
    for (slot, word) in words.into_iter().enumerate() {
        let addr = SLOT + slot as u32 * 2;
        b[0].advance(15).unwrap();
        for bus in &b {
            assert_eq!(bus.read_half(addr), Ok(0xffff));
            assert_eq!(bus.read_half(IF), Ok(0));
        }
        b[0].advance(1).unwrap();
        for bus in &b {
            assert_eq!(bus.read_half(addr), Ok(word));
        }
    }
    for (id, bus) in b.iter_mut().enumerate() {
        let role = (id as u16) << 4 | if id == 0 { 0 } else { 4 };
        assert_eq!(bus.read_half(CNT), Ok(0x6008 | role));
        assert_eq!(bus.read_half(IF), Ok(0x80));
        bus.write_half(IF, 0x80).unwrap();
        assert_eq!(bus.read_half(IF), Ok(0));
    }
}

#[test]
fn departing_station_aborts_round_and_vacant_slot_is_skipped() {
    let mut b = stations(4);
    for bus in &mut b {
        bus.write_half(CNT, 0x6000).unwrap();
    }
    b[0].write_half(CNT, 0x6080).unwrap();
    b[0].advance(8).unwrap();
    drop(b.remove(2));
    assert_eq!(b[0].read_half(CNT), Ok(0x6048));
    assert_eq!(b[1].read_half(IF), Ok(0));
    b[2].write_half(SEND, 0xcafe).unwrap();
    b[0].write_half(CNT, 0x6080).unwrap();
    b[0].advance(49).unwrap();
    assert_eq!(b[1].read_word(SLOT + 4), Ok(0xcafeffff));
    assert_eq!(b[2].read_half(IF), Ok(0x80));
}

#[test]
fn slave_echoes_32_byte_message_on_following_rounds() {
    let mut b = stations(2);
    for bus in &mut b {
        bus.write_half(CNT, 0x2000).unwrap();
    }
    let mut previous = 0;
    for byte in (0..=32u16).step_by(2) {
        let word = byte | ((byte + 1) << 8);
        b[0].write_half(SEND, word).unwrap();
        b[0].write_half(CNT, 0x2080).unwrap();
        b[0].advance(33).unwrap();
        assert_eq!(b[0].read_half(SLOT + 2), Ok(previous));
        let received = b[1].read_half(SLOT).unwrap();
        assert_eq!(received, word);
        b[1].write_half(SEND, received).unwrap();
        previous = word;
    }
}
