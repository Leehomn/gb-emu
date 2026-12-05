use gba_cpu::{Bus, Cpu};

fn midi(freq: u32, key: u32, fine: u32) -> u32 {
    let wave = 0x0200_1230;
    let mut bus = Bus::new(&[0xef1f_0000]);
    bus.write_word(wave + 4, freq).unwrap();
    let mut cpu = Cpu::new();
    cpu.regs[..3].copy_from_slice(&[wave, key, fine]);
    cpu.step(&mut bus).unwrap();
    cpu.regs[0]
}

#[test]
fn whole_octaves_use_the_full_frequency_word() {
    assert_eq!(midi(0x12345, 168, 0), 0x91a2);
    assert_eq!(midi(0x12345, 156, 0), 0x48d1);
    assert_eq!(midi(65536, 0, 0), 2);
}

#[test]
fn fine_pitch_interpolates_between_semitones() {
    assert_eq!(midi(65536, 168, 128), 33742);
    assert_eq!(midi(65536, 168, 256), 32768);
}

#[test]
fn zero_frequency_and_maximum_arguments() {
    assert_eq!(midi(0, 0, 0), 0);
    assert_eq!(midi(0, 178, 255), 0);
    assert_eq!(midi(u32::MAX, u32::MAX, u32::MAX), 4053020521);
    assert_eq!(midi(u32::MAX, 179, 0), 4053020521);
}

#[test]
fn thumb_swi_returns_frequency() {
    let mut bus = Bus::new(&[0xe12f_ff13, 0xdf1f]);
    let wave = 0x0300_0040;
    bus.write_word(wave + 4, 64000).unwrap();
    let mut cpu = Cpu::new();
    cpu.regs[..4].copy_from_slice(&[wave, 168, 0, gba_cpu::ROM_START + 5]);
    cpu.step(&mut bus).unwrap();
    cpu.step(&mut bus).unwrap();
    assert_eq!(cpu.regs[0], 32000);
}
