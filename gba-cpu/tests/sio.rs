use gba_cpu::Bus;

const DATA32: u32 = 0x0400_0120;
const CNT: u32 = 0x0400_0128;
const DATA8: u32 = 0x0400_012A;
const IE: u32 = 0x0400_0200;
const IF: u32 = 0x0400_0202;

#[test]
fn control_masks_and_idle_loopback() {
    let mut bus = Bus::new(&[]);
    bus.write_half(CNT, 0xDF7F).unwrap();
    assert_eq!(bus.read_half(CNT), Ok(0x5F0F));
    bus.write_byte(CNT, 4).unwrap();
    assert_eq!(bus.read_half(CNT), Ok(0x5F00));
    bus.write_half(0x0400_0134, 0xFFFF).unwrap();
    // JOY 模式下低四位反映引脚电平。
    assert_eq!(bus.read_half(0x0400_0134), Ok(0xC1FC));
}

#[test]
fn separate_byte_and_word_data_registers() {
    let mut bus = Bus::new(&[]);
    bus.write_half(CNT, 0x1000).unwrap();
    bus.write_word(DATA32, 0xBA98_7654).unwrap();
    bus.write_byte(DATA32 + 2, 0x32).unwrap();
    assert_eq!(bus.read_half(DATA32 + 2), Ok(0xBA32));
    bus.write_half(CNT, 0).unwrap();
    bus.write_half(DATA8, 0xFF81).unwrap();
    assert_eq!(bus.read_half(DATA8), Ok(0xFF81));
    assert_eq!(bus.read_byte(DATA8), Ok(0x81));
    bus.write_byte(DATA8, 0x23).unwrap();
    assert_eq!(bus.read_half(DATA8), Ok(0xFF23));
    bus.write_half(CNT, 0x1000).unwrap();
    assert_eq!(bus.read_word(DATA32), Ok(0xBA32_7654));
}

#[test]
fn loopback_shifts_at_both_rates_and_finishes_on_last_edge() {
    for (mode, bits) in [(0, 8), (0x1000, 32)] {
        for (speed, period) in [(0, 64), (2, 8)] {
            let mut bus = Bus::new(&[]);
            let control = 0x4001 | mode | speed;
            bus.write_half(IE, 0x80).unwrap();
            bus.write_half(CNT, 0x1000).unwrap();
            bus.write_word(DATA32, 0x8001_5603).unwrap();
            bus.write_half(CNT, control).unwrap();
            bus.write_byte(DATA8, 0x83).unwrap();
            bus.write_half(CNT, control | 0x80).unwrap();
            bus.advance(period + 1).unwrap();
            assert_eq!(bus.read_byte(DATA8), Ok(0x83));
            assert_eq!(bus.read_word(DATA32), Ok(if bits == 8 { 0 } else { 0x8001_5603 }));
            assert_eq!(bus.read_half(IF), Ok(0));
            bus.advance(1).unwrap();
            if bits == 8 {
                assert_eq!(bus.read_byte(DATA8), Ok(7));
            } else {
                assert_eq!(bus.read_word(DATA32), Ok(0x0002_AC07));
            }
            bus.advance((bits - 1) * period - 1).unwrap();
            assert_ne!(bus.read_half(CNT).unwrap() & 0x80, 0);
            assert_eq!(bus.read_half(IF), Ok(0));
            bus.advance(1).unwrap();
            assert_eq!(bus.read_half(CNT), Ok(control));
            assert_eq!(bus.read_half(IF), Ok(0x80));
            assert_eq!(bus.read_byte(DATA8), Ok(0x83));
            bus.write_half(CNT, 0x1000).unwrap();
            assert_eq!(bus.read_word(DATA32), Ok(0x8001_5603));
            bus.write_half(IF, 0x80).unwrap();
            assert_eq!(bus.read_half(IF), Ok(0));
        }
    }
}

#[test]
fn external_clock_waits_and_can_be_cancelled() {
    let mut bus = Bus::new(&[]);
    bus.write_half(CNT, 0x4080).unwrap();
    bus.advance(2048).unwrap();
    assert_eq!(bus.read_half(CNT), Ok(0x4080));
    bus.write_half(CNT, 0x4001).unwrap();
    bus.advance(512).unwrap();
    assert_eq!(bus.read_half(IF), Ok(0));
}

#[test]
fn completion_latches_if_independently_of_ie() {
    for (control, expected) in [(0x83, 0), (0x4083, 0x80)] {
        let mut bus = Bus::new(&[]);
        bus.write_half(CNT, control).unwrap();
        bus.advance(65).unwrap();
        assert_eq!(bus.read_half(IF), Ok(0));
        bus.advance(1).unwrap();
        assert_eq!(bus.read_half(IF), Ok(expected));
    }
}

#[test]
fn inactive_data_slots_and_disconnected_pins_follow_mode() {
    let mut bus = Bus::new(&[]);
    for (mode, pins) in [(0, 5), (0x2000, 15), (0x3000, 15)] {
        bus.write_half(CNT, mode).unwrap();
        bus.write_word(DATA32, 0x1234_5678).unwrap();
        assert_eq!(bus.read_word(DATA32), Ok(0));
        assert_eq!(bus.read_word(DATA32 + 4), Ok(0));
        bus.write_half(0x0400_0134, 0x01ff).unwrap();
        assert_eq!(bus.read_half(0x0400_0134), Ok(0x01f0 | pins));
    }
    bus.write_half(CNT, 0x6080).unwrap();
    assert_eq!(bus.read_half(CNT), Ok(0x608c));
}
