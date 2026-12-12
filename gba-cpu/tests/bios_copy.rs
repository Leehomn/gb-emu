use gba_cpu::{Bus, Cpu, ROM_START};

const SRC: u32 = 0x0200_0100;
const DST: u32 = 0x0300_0100;
const WORD: u32 = 1 << 26;
const FILL: u32 = 1 << 24;

fn run(service: u8, src: u32, dst: u32, mode: u32) -> (Cpu, Bus) {
    let mut cpu = Cpu::new();
    let mut bus = if service == 11 {
        Bus::new(&[0xEF00_0000 | (u32::from(service) << 16)])
    } else {
        cpu.regs[3] = ROM_START + 5;
        let mut bus = Bus::new(&[0xE12F_FF13, 0xDF00 | u32::from(service)]);
        cpu.step(&mut bus).unwrap();
        bus
    };
    for offset in 0..80 {
        bus.write_byte(SRC + offset, offset as u8 + 1).unwrap();
        bus.write_byte(DST + offset, 0xee).unwrap();
    }
    cpu.regs[..3].copy_from_slice(&[src, dst, mode]);
    cpu.step(&mut bus).unwrap();
    (cpu, bus)
}

fn bytes(bus: &Bus, address: u32, count: u32) -> Vec<u8> {
    (0..count).map(|offset| bus.read_byte(address + offset).unwrap()).collect()
}

#[test]
fn cpu_set_word_copy() {
    let (_, bus) = run(11, SRC, DST, WORD | 3);
    assert_eq!(bytes(&bus, DST, 12), bytes(&bus, SRC, 12));
    assert_eq!(bus.read_byte(DST + 12), Ok(0xee));
}

#[test]
fn cpu_set_halfword_tail() {
    let (_, bus) = run(11, SRC + 2, DST, 3);
    assert_eq!(bytes(&bus, DST, 7), [3, 4, 5, 6, 7, 8, 0xee]);
}

#[test]
fn cpu_set_fixed_source() {
    for (width, pattern) in [(0, vec![1, 2]), (WORD, vec![1, 2, 3, 4])] {
        let (cpu, bus) = run(11, SRC, DST, width | FILL | 3);
        let size = 3 * pattern.len() as u32;
        assert_eq!(bytes(&bus, DST, size), pattern.repeat(3));
        assert_eq!(&cpu.regs[..2], &[SRC, DST + size]);
    }
}

#[test]
fn cpu_set_zero_count() {
    let (cpu, bus) = run(11, SRC, DST, WORD | FILL);
    assert_eq!(&cpu.regs[..2], &[SRC, DST]);
    assert_eq!(bus.read_byte(DST), Ok(0xee));
}

#[test]
fn cpu_set_one_ignores_reserved_bits() {
    let (_, bus) = run(11, SRC, DST, 0x8020_0001);
    assert_eq!(bytes(&bus, DST, 3), [1, 2, 0xee]);
}

#[test]
fn cpu_set_copy_endpoints() {
    for (mode, size) in [(3, 6), (WORD | 3, 12)] {
        let (cpu, _) = run(11, SRC, DST, mode);
        assert_eq!(&cpu.regs[..2], &[SRC + size, DST + size]);
    }
}

#[test]
fn fast_set_whole_block() {
    let (_, bus) = run(12, SRC, DST, 8);
    assert_eq!(bytes(&bus, DST, 32), bytes(&bus, SRC, 32));
    assert_eq!(bus.read_byte(DST + 32), Ok(0xee));
}

#[test]
fn fast_set_partial_block() {
    // GBATEK「BIOS Memory Copy」：GBA 每轮装载并存储八个字，没有按字处理尾部的分支。
    let (cpu, bus) = run(12, SRC, DST, 9);
    assert_eq!(bytes(&bus, DST, 64), bytes(&bus, SRC, 64));
    assert_eq!(bus.read_byte(DST + 64), Ok(0xee));
    assert_eq!(&cpu.regs[..2], &[SRC + 64, DST + 64]);
}

#[test]
fn fast_set_fill() {
    let (cpu, bus) = run(12, SRC, DST, FILL | 1);
    assert_eq!(bytes(&bus, DST, 32), [1, 2, 3, 4].repeat(8));
    assert_eq!(&cpu.regs[..2], &[SRC, DST + 32]);
}

#[test]
fn fast_set_zero_count() {
    let (cpu, bus) = run(12, SRC, DST, 0);
    assert_eq!(&cpu.regs[..2], &[SRC, DST]);
    assert_eq!(bus.read_byte(DST), Ok(0xee));
}

#[test]
fn unaligned_halfword_fill() {
    // 不抛对齐异常：ARM7 的奇地址 LDRH 旋转八位，STRH 忽略地址最低位。
    let (_, bus) = run(11, SRC + 1, DST + 1, FILL | 1);
    assert_eq!(bytes(&bus, DST, 3), [2, 0, 0xee]);
}

#[test]
fn fast_set_overlapping_block() {
    let (_, bus) = run(12, SRC, SRC + 4, 8);
    assert_eq!(bytes(&bus, SRC + 4, 32), (1..=32).collect::<Vec<u8>>());
}

#[test]
fn bios_source_rejected() {
    for service in [11, 12] {
        let (cpu, bus) = run(service, 0, DST, 8);
        assert_eq!(&cpu.regs[..2], &[0, DST]);
        assert_eq!(bus.read_byte(DST), Ok(0xee));
    }
}

#[test]
fn thumb_swi_0d_returns_bios_checksum() {
    let mut bus = Bus::new(&[0xE12F_FF13, 0xDF0D]);
    let mut cpu = Cpu::new();
    cpu.regs[3] = ROM_START + 5;
    cpu.step(&mut bus).unwrap();
    cpu.step(&mut bus).unwrap();
    assert_eq!(cpu.regs[0], 0xBAAE_187F);
    assert_eq!(cpu.regs[1], 1);
    assert_eq!(cpu.regs[3], 0x4000);
}
