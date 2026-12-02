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
    bus.advance(8).unwrap();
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
