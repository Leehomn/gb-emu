use gba_cpu::{Bus, Cpu, ROM_START};

fn boot(code: &[u32]) -> (Cpu, Bus) {
    let mut bus = Bus::new(code);
    bus.load_builtin_bios().unwrap();
    let mut cpu = Cpu::from_reset();
    for _ in 0..32 {
        if cpu.pc() == ROM_START { break; }
        cpu.step(&mut bus).unwrap();
    }
    assert_eq!(cpu.pc(), ROM_START);
    assert_eq!(cpu.cpsr() & 0xff, 0x1f);
    assert_eq!(cpu.regs[13], 0x0300_7f00);
    (cpu, bus)
}

#[test]
fn arm_swi_uses_vector_supervisor_stack_and_protected_prefetch() {
    let (mut cpu, mut bus) = boot(&[0xe591_2000, 0xef08_0000, 0xe591_3000, 0xe594_3000]);
    cpu.step(&mut bus).unwrap();
    assert_eq!(cpu.regs[2], 0xe129_f000);
    cpu.regs[0] = 81;
    cpu.step(&mut bus).unwrap();
    assert_eq!(cpu.pc(), 8);
    assert_eq!(cpu.cpsr() & 31, 0x13);
    assert_eq!(cpu.regs[13], 0x0300_7fe0);
    cpu.step(&mut bus).unwrap();
    assert_eq!(cpu.pc(), 0x100);
    cpu.step(&mut bus).unwrap();
    assert_eq!((cpu.pc(), cpu.regs[0], cpu.regs[13]), (ROM_START + 8, 9, 0x0300_7f00));
    // Sqrt(81) 还会把 9 写入 r1、r3。先保留原指令验证非对齐读取，再用 r4 读对齐的锁存字。
    assert_eq!((cpu.regs[1], cpu.regs[3]), (9, 9));
    cpu.regs[4] = 0;
    cpu.step(&mut bus).unwrap();
    assert_eq!(cpu.regs[3], 0xe3a0_2004u32.rotate_right(8));
    cpu.step(&mut bus).unwrap();
    assert_eq!(cpu.regs[3], 0xe3a0_2004);
}

#[test]
fn thumb_swi_returns_in_thumb_state() {
    let (mut cpu, mut bus) = boot(&[0xe12f_ff14, 0x3501_df06]);
    cpu.regs[4] = ROM_START + 5;
    cpu.regs[0] = 23;
    cpu.regs[1] = 5;
    for _ in 0..4 { cpu.step(&mut bus).unwrap(); }
    assert_eq!(cpu.pc(), ROM_START + 6);
    assert_eq!(cpu.cpsr() & 0x3f, 0x3f);
    assert_eq!(&cpu.regs[..2], &[4, 3]);
    cpu.step(&mut bus).unwrap();
    assert_eq!(cpu.regs[5], 1);
}

#[test]
fn loading_an_external_bios_disables_the_builtin_bridge() {
    let (mut cpu, mut bus) = boot(&[0xef08_0000]);
    let mut external = vec![0; 16384];
    external[8..12].copy_from_slice(&0xea00_003cu32.to_le_bytes());
    external[256..260].copy_from_slice(&0xe7f0_00f0u32.to_le_bytes());
    bus.load_bios(external).unwrap();
    cpu.regs[0] = 81;
    for _ in 0..3 { cpu.step(&mut bus).unwrap(); }
    assert_eq!(cpu.regs[0], 81);
    assert_ne!(cpu.pc(), ROM_START + 4);
}

#[test]
fn irq_runs_the_live_handler_and_restores_registers() {
    let (mut cpu, mut bus) = boot(&[0xeaff_fffe]);
    let handler = 0x0300_0100;
    bus.write_word(0x0300_7ffc, handler).unwrap();
    bus.write_word(handler, 0xe3a0_0001).unwrap();
    bus.write_word(handler + 4, 0xe1c6_00b0).unwrap();
    bus.write_word(handler + 8, 0xe12f_ff1e).unwrap();
    cpu.regs[6] = 0x0400_0202;
    cpu.regs[0] = 42;
    bus.write_half(0x0400_0004, 8).unwrap();
    bus.write_half(0x0400_0200, 1).unwrap();
    bus.write_half(0x0400_0208, 1).unwrap();
    bus.advance(1232 * 160 + 8).unwrap();
    cpu.step(&mut bus).unwrap();
    assert_eq!((cpu.pc(), cpu.regs[13]), (0x18, 0x0300_7fa0));
    for _ in 0..10 { cpu.step(&mut bus).unwrap(); }
    assert_eq!(bus.read_half(0x0400_0202), Ok(0));
    assert_eq!((cpu.pc(), cpu.regs[0]), (ROM_START, 42));
}

#[test]
fn intrwait_resumes_at_the_call_and_restores_the_system_stack() {
    let (mut cpu, mut bus) = boot(&[0xef05_0000, 0xeaff_fffe]);
    let handler = 0x0300_0100;
    // 中断例程清 IF，再写回 BIOS 等待标志。
    let code = [
        0xe3a0_1001, 0xe59f_2014, 0xe1c2_10b0, 0xe59f_2010,
        0xe1d2_30b0, 0xe183_3001, 0xe1c2_30b0, 0xe12f_ff1e,
        0x0400_0202, 0x0300_7ff8,
    ];
    for (i, word) in code.into_iter().enumerate() {
        bus.write_word(handler + 4 * i as u32, word).unwrap();
    }
    bus.write_word(0x0300_7ffc, handler).unwrap();
    bus.write_half(0x0400_0004, 8).unwrap();
    bus.write_half(0x0400_0200, 1).unwrap();
    for _ in 0..3 { cpu.step(&mut bus).unwrap(); }
    assert_eq!(cpu.pc(), ROM_START);
    bus.advance(1232 * 160).unwrap();
    for _ in 0..64 {
        cpu.step(&mut bus).unwrap();
        if cpu.pc() == ROM_START + 4 { break; }
    }
    assert_eq!((cpu.pc(), cpu.regs[13]), (ROM_START + 4, 0x0300_7f00));
    assert_eq!(bus.read_half(0x0400_0202), Ok(0));
}

#[test]
fn soft_reset_uses_the_selected_ram_entry() {
    let (mut cpu, mut bus) = boot(&[0xef00_0000]);
    bus.write_byte(0x0300_7ffa, 1).unwrap();
    bus.write_word(0x0200_0000, 0xe3a0_4007).unwrap();
    for _ in 0..3 { cpu.step(&mut bus).unwrap(); }
    assert_eq!(cpu.pc(), 0x0200_0000);
    cpu.step(&mut bus).unwrap();
    assert_eq!(cpu.regs[4], 7);
}
