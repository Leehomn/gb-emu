use gba_cpu::{Bus, Fault};

const DATA: u32 = 0x080000c4;
const DIR: u32 = DATA + 2;
const ENABLE: u32 = DATA + 4;
const DATE: [u8; 7] = [0x24, 2, 0x29, 4, 0x23, 0x59, 0x59];

fn cartridge() -> Bus {
    let mut rom = vec![0xab; 256];
    rom[..6].copy_from_slice(b"SRAM_V");
    Bus::from_rom(rom).unwrap()
}

fn command(bus: &mut Bus, command: u8) {
    bus.write_half(DATA, 1).unwrap();
    bus.write_half(DIR, 7).unwrap();
    bus.write_half(DATA, 5).unwrap();
    for shift in (0..8).rev() { send(bus, command >> shift); }
}

fn send(bus: &mut Bus, bit: u8) {
    let low = 4 | u16::from(bit & 1) << 1;
    for pins in [low, low, low | 1] { bus.write_half(DATA, pins).unwrap(); }
}

fn set(bus: &mut Bus, date: &[u8]) {
    command(bus, 0x64);
    for byte in date { for shift in 0..8 { send(bus, byte >> shift); } }
    bus.write_half(DATA, 1).unwrap();
}

fn receive(bus: &mut Bus) -> u8 {
    let mut byte = 0;
    for shift in 0..8 {
        for pins in [4, 4, 5] { bus.write_half(DATA, pins).unwrap(); }
        let pins = bus.read_half(DATA).unwrap();
        assert_eq!(pins, bus.read_byte(DATA).unwrap().into());
        byte |= (((pins >> 1) & 1) as u8) << shift;
    }
    byte
}

fn get(bus: &mut Bus) -> [u8; 7] {
    command(bus, 0x65);
    bus.write_half(DIR, 5).unwrap();
    std::array::from_fn(|_| receive(bus))
}

fn enabled() -> Bus {
    let mut bus = cartridge();
    bus.enable_rtc(100);
    bus.write_byte(ENABLE, 1).unwrap();
    bus
}

#[test]
fn bare_cartridge_preserves_rom_ports() {
    let mut bus = cartridge();
    for addr in [DATA, DIR, ENABLE] {
        assert_eq!(bus.read_half(addr), Ok(0xabab));
        assert_eq!(bus.read_byte(addr), Ok(0xab));
        assert_eq!(bus.write_half(addr, 1), Err(Fault::ReadOnly(addr)));
        assert_eq!(bus.write_byte(addr, 1), Err(Fault::ReadOnly(addr)));
    }
    assert!(bus.rtc_save().is_none());
}

#[test]
fn gpio_masks_read_gate_and_probe() {
    let mut bus = cartridge();
    bus.enable_rtc(0);
    bus.write_byte(DIR, 0xff).unwrap();
    assert_eq!(bus.read_half(DIR), Ok(0xabab));
    bus.write_half(ENABLE, 0xffff).unwrap();
    assert_eq!(bus.read_half(ENABLE), Ok(1));
    assert_eq!(bus.read_byte(DIR), Ok(15));
    bus.write_byte(DATA, 0xff).unwrap();
    assert_eq!(bus.read_half(DATA), Ok(15));
    command(&mut bus, 0x63);
    bus.write_half(DIR, 5).unwrap();
    assert_eq!(receive(&mut bus), 0x40);
}

#[test]
fn gpio_round_trip_rejects_partial_or_invalid_dates() {
    let mut bus = enabled();
    set(&mut bus, &DATE);
    assert_eq!(get(&mut bus), DATE);
    set(&mut bus, &[0x99, 1]);
    set(&mut bus, &[0x23, 2, 0x29, 4, 0, 0, 0]);
    set(&mut bus, &[0x24, 1, 1, 0, 0, 0, 0x1a]);
    assert_eq!(get(&mut bus), DATE);
}

#[test]
fn leap_midnight_and_read_snapshot() {
    let mut bus = enabled();
    set(&mut bus, &DATE);
    command(&mut bus, 0x65);
    bus.write_half(DIR, 5).unwrap();
    bus.tick_to(101);
    assert_eq!(std::array::from_fn(|_| receive(&mut bus)), DATE);
    bus.tick_to(99);
    assert_eq!(get(&mut bus), [0x24, 3, 1, 5, 0, 0, 0]);
    set(&mut bus, &[0x99, 0x12, 0x31, 6, 0x23, 0x59, 0x59]);
    bus.tick_to(102);
    assert_eq!(get(&mut bus), [0, 1, 1, 0, 0, 0, 0]);
}

#[test]
fn sidecar_round_trip_preserves_raw_save_and_offline_time() {
    let mut bus = enabled();
    bus.write_byte(0x0e000001, 0x77).unwrap();
    set(&mut bus, &DATE);
    let sidecar = bus.rtc_save().unwrap();
    let mut reopened = enabled();
    reopened.restore_save(bus.save_data()).unwrap();
    reopened.restore_rtc(&sidecar).unwrap();
    assert_eq!(reopened.restore_rtc(&sidecar[1..]), Err(Fault::InvalidRtcSave));
    reopened.write_byte(ENABLE, 1).unwrap();
    assert_eq!(get(&mut reopened), DATE);
    reopened.tick_to(102);
    assert_eq!(get(&mut reopened), [0x24, 3, 1, 5, 0, 0, 1]);
    assert_eq!(reopened.save_data(), bus.save_data());
}

fn write_status(bus: &mut Bus, status: u8) {
    command(bus, 0x62);
    for shift in 0..8 { send(bus, status >> shift); }
}

fn read_register<const N: usize>(bus: &mut Bus, opcode: u8) -> [u8; N] {
    command(bus, opcode);
    bus.write_half(DIR, 5).unwrap();
    std::array::from_fn(|_| receive(bus))
}

#[test]
fn time_only_latches_default_24h_time() {
    let mut bus = enabled();
    set(&mut bus, &DATE);
    assert_eq!(read_register(&mut bus, 0x67), [0x23, 0x59, 0x59]);
    command(&mut bus, 0x67);
    bus.write_half(DIR, 5).unwrap();
    bus.tick_to(101);
    assert_eq!(std::array::from_fn(|_| receive(&mut bus)), [0x23, 0x59, 0x59]);
}

#[test]
fn status_clears_power_flag_after_full_read() {
    let mut bus = enabled();
    write_status(&mut bus, 0xbf);
    command(&mut bus, 0x63);
    bus.write_half(DIR, 5).unwrap();
    bus.write_half(DATA, 4).unwrap();
    assert_eq!(read_register(&mut bus, 0x63), [0x80]);
    assert_eq!(read_register(&mut bus, 0x63), [0]);
}

#[test]
fn hours_round_trip_across_modes() {
    let mut bus = enabled();
    let mut date = DATE;
    for (wire, internal) in [(0x12, 0), (0x01, 1), (0x92, 0x12), (0x86, 0x18), (0x91, 0x23)] {
        write_status(&mut bus, 0);
        date[4] = wire;
        set(&mut bus, &date);
        assert_eq!(get(&mut bus), date);
        assert_eq!(read_register(&mut bus, 0x67), [wire, 0x59, 0x59]);
        write_status(&mut bus, 0x40);
        assert_eq!(get(&mut bus)[4], internal);
    }
    date[4] = 0xa3;
    set(&mut bus, &date);
    assert_eq!(get(&mut bus), DATE);
}

#[test]
fn invalid_12h_writes_preserve_date() {
    let mut bus = enabled();
    set(&mut bus, &DATE);
    write_status(&mut bus, 0);
    for hour in [0x00, 0x13, 0x8a] {
        set(&mut bus, &[0x25, 1, 1, 0, hour, 0, 0]);
        write_status(&mut bus, 0x40);
        assert_eq!(get(&mut bus), DATE);
        write_status(&mut bus, 0);
    }
}

#[test]
fn reset_after_partial_command_preserves_time() {
    let mut bus = enabled();
    set(&mut bus, &DATE);
    bus.write_half(DATA, 5).unwrap();
    for bit in [0, 1, 1] { send(&mut bus, bit); }
    command(&mut bus, 0x60);
    assert_eq!(get(&mut bus), DATE);
}
