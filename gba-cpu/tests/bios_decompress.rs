use gba_cpu::{Bus, Cpu, ROM_START};

const SRC: u32 = 0x0200_0000;
const RAM: u32 = 0x0300_0000;
const VRAM: u32 = 0x0601_0000;

fn unpack(service: u8, tag: u8, size: u32, data: &[u8], dst: u32) -> Bus {
    let mut cpu = Cpu::new();
    let mut bus = if service % 2 == 0 {
        Bus::new(&[0xef00_0000 | (u32::from(service) << 16)])
    } else {
        let mut bus = Bus::new(&[0xe12f_ff13, 0xdf00 | u32::from(service)]);
        cpu.regs[3] = ROM_START + 5;
        cpu.step(&mut bus).unwrap();
        bus
    };
    bus.write_word(SRC, size << 8 | u32::from(tag)).unwrap();
    for (index, &value) in data.iter().enumerate() {
        bus.write_byte(SRC + 4 + index as u32, value).unwrap();
    }
    cpu.regs[..2].copy_from_slice(&[SRC, dst]);
    cpu.step(&mut bus).unwrap();
    bus
}

fn check(bus: &Bus, dst: u32, expected: &[u8]) {
    for (index, &value) in expected.iter().enumerate() {
        assert_eq!(bus.read_byte(dst + index as u32), Ok(value), "byte {index}");
    }
}

#[test]
fn lz_crosses_flag_groups_and_overlaps_at_max_length() {
    for (service, dst) in [(0x11, RAM), (0x12, VRAM)] {
        let data = [0, 1, 2, 3, 4, 5, 6, 7, 8, 0x80, 0xf0, 1];
        let bus = unpack(service, 0x10, 26, &data, dst);
        check(&bus, dst, &[1, 2, 3, 4, 5, 6, 7, 8]);
        check(&bus, dst + 8, &[7, 8].repeat(9));
        check(&bus, dst + 26, &[0]);
    }
}

#[test]
fn lz_minimum_match_reads_only_committed_output() {
    let data = [0x40, 0x45, 0, 0];
    check(&unpack(0x11, 0x10, 4, &data, RAM), RAM, &[0x45; 4]);
    check(&unpack(0x12, 0x10, 4, &data, VRAM), VRAM, &[0x45, 0, 0, 0]);
}

#[test]
fn lz_uses_all_twelve_distance_bits() {
    let mut data = Vec::new();
    for index in 0..512 {
        data.push(0);
        data.extend([if index == 0 { 0x41 } else { 0x62 }; 8]);
    }
    data.extend([0x80, 0x0f, 0xff]);
    let bus = unpack(0x11, 0x10, 4099, &data, RAM);
    check(&bus, RAM + 4095, &[0x62, 0x41, 0x41, 0x41, 0]);
}

#[test]
fn rl_minimum_runs_share_a_halfword() {
    let bus = unpack(0x15, 0x30, 4, &[0, 0xa5, 0x80, 0x33], VRAM);
    check(&bus, VRAM, &[0xa5, 0x33, 0x33, 0x33]);
}

#[test]
fn rl_mixes_maximum_literal_and_repeat_runs() {
    let mut data = vec![127];
    data.extend(0..128);
    data.extend([255, 0x75]);
    for (service, dst) in [(0x14, RAM), (0x15, VRAM)] {
        let bus = unpack(service, 0x30, 258, &data, dst);
        check(&bus, dst, &data[1..129]);
        check(&bus, dst + 128, &[0x75; 130]);
        check(&bus, dst + 258, &[0]);
    }
}

#[test]
fn diff8_wraps_and_crosses_vram_and_palette_mirrors() {
    for (service, dst, mirror) in [(0x16, RAM, RAM + 2), (0x17, 0x0601_7ffe, VRAM),
                                   (0x17, 0x0500_03fe, 0x0500_0000)] {
        let bus = unpack(service, 0x81, 4, &[254, 4, 255, 8], dst);
        check(&bus, dst, &[254, 2]);
        check(&bus, mirror, &[1, 9]);
    }
}

#[test]
fn diff16_wraps_halfwords() {
    let bus = unpack(0x18, 0x82, 6, &[254, 255, 4, 0, 255, 255], VRAM);
    check(&bus, VRAM, &[254, 255, 2, 0, 1, 0]);
}

#[test]
fn huffman_follows_relative_children_and_restarts_across_words() {
    let mut data = vec![3, 0x81, 0, 0, 0x41, 0xc0, 0x42, 0x43];
    data.extend(1u32.to_le_bytes());
    data.extend(0x8000_0000u32.to_le_bytes());
    let bus = unpack(0x13, 0x28, 32, &data, VRAM);
    check(&bus, VRAM, &[0x41; 31]);
    check(&bus, VRAM + 31, &[0x43]);
}

#[test]
fn huffman_packs_first_symbol_in_low_nibble() {
    let bus = unpack(0x13, 0x24, 4, &[1, 0xc0, 2, 9, 0, 0, 0, 0x53], VRAM);
    check(&bus, VRAM, &[0x92, 0x92, 0x22, 0x99]);
}
