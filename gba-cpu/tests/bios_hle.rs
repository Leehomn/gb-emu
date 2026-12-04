use gba_cpu::{Bus, Cpu, ROM_START};

const FLAGS: u32 = 0x0300_7ff8;

#[test]
fn cartridge_entry_and_swi_leave_protected_bios_prefetch() {
    let mut bus = Bus::new(&[0xe591_2000, 0xef08_0000, 0xe591_3000]);
    let mut cpu = Cpu::skip_bios(&mut bus);
    assert_eq!(bus.read_half(0x0400_0006), Ok(126));
    cpu.step(&mut bus).unwrap();
    assert_eq!(cpu.regs[2], 0xe129_f000);
    cpu.step(&mut bus).unwrap();
    cpu.step(&mut bus).unwrap();
    assert_eq!(cpu.regs[3], 0xe3a0_2004);
}

#[test]
fn protected_bios_reads_follow_irq_entry_and_return_prefetch() {
    let mut bus = Bus::new(&[0xe593_5000]);
    let mut cpu = Cpu::new();
    let handler = 0x0300_0100;
    bus.write_word(FLAGS + 4, handler).unwrap();
    bus.write_word(handler, 0xe593_4000).unwrap();
    bus.write_word(handler + 4, 0xe12f_ff1e).unwrap();
    bus.write_half(0x0400_0004, 8).unwrap();
    bus.write_half(0x0400_0200, 1).unwrap();
    bus.write_half(0x0400_0208, 1).unwrap();
    bus.advance(1232 * 160 + 8).unwrap();
    cpu.step(&mut bus).unwrap();
    bus.write_half(0x0400_0202, 1).unwrap();
    for _ in 0..10 { cpu.step(&mut bus).unwrap(); }
    assert_eq!((cpu.regs[4], cpu.regs[5]), (0xe25e_f004, 0xe55e_c002));
}

#[test]
fn missing_handler_branches_to_zero_instead_of_suppressing_irq() {
    let mut bus = Bus::new(&[0xeaff_fffe]);
    let mut cpu = Cpu::new();
    bus.write_half(0x0400_0004, 8).unwrap();
    bus.write_half(0x0400_0200, 1).unwrap();
    bus.write_half(0x0400_0208, 1).unwrap();
    bus.advance(1232 * 160 + 8).unwrap();
    cpu.step(&mut bus).unwrap();
    assert_eq!(cpu.pc(), 0x18);
    for _ in 0..5 { cpu.step(&mut bus).unwrap(); }
    assert_eq!(cpu.pc(), 0);
    assert_eq!(bus.read_half(0x0400_0202), Ok(1));
}

#[test]
fn irq_vector_fetches_live_handler_and_returns_to_thumb() {
    let mut bus = Bus::new(&[0xe12f_ff14, 0x3501_3501]); // bx r4; adds r5,#1 twice
    let mut cpu = Cpu::new();
    cpu.regs[4] = ROM_START + 5;
    cpu.regs[0] = 0xcafe;
    cpu.step(&mut bus).unwrap();
    bus.write_half(0x0400_0004, 8).unwrap();
    bus.write_half(0x0400_0200, 1).unwrap();
    bus.write_half(0x0400_0208, 1).unwrap();
    bus.advance(1232 * 160).unwrap();
    bus.advance(8).unwrap();
    cpu.step(&mut bus).unwrap();
    assert_eq!(cpu.pc(), 0x18);
    assert_eq!(bus.read_half(0x0400_0202), Ok(1));

    let handler = 0x0300_0100;
    bus.write_word(FLAGS + 4, handler | 1).unwrap();
    bus.write_word(handler, 0xe3a0_0001).unwrap(); // mov r0,#1
    bus.write_word(handler + 4, 0xe1c6_00b0).unwrap(); // strh r0,[r6]
    bus.write_word(handler + 8, 0xe12f_ff1e).unwrap(); // bx lr
    cpu.regs[6] = 0x0400_0202;
    for _ in 0..10 {
        cpu.step(&mut bus).unwrap();
    }
    assert_eq!(cpu.pc(), ROM_START + 4);
    assert_eq!(cpu.regs[0], 0xcafe);
    assert_eq!(bus.read_half(0x0400_0202), Ok(0));
    assert_eq!(bus.read_half(FLAGS), Ok(0));
    cpu.step(&mut bus).unwrap();
    cpu.step(&mut bus).unwrap();
    assert_eq!(cpu.regs[5], 2);
}

#[test]
fn vblank_wait_discards_old_flag_and_runs_guest_irq_handler() {
    // The handler acknowledges IF and adds VBlank to the BIOS flag word.
    let mut bus = Bus::new(&[0xef05_0000, 0xeaff_fffe]);
    let handler = 0x0300_0100;
    for (i, op) in [
        0xe3a0_1001, // mov r1,#1
        0xe59f_2014, // ldr r2,=IF
        0xe1c2_10b0, // strh r1,[r2]
        0xe59f_2010, // ldr r2,=FLAGS
        0xe1d2_30b0, // ldrh r3,[r2]
        0xe183_3001, // orr r3,r3,r1
        0xe1c2_30b0, // strh r3,[r2]
        0xe12f_ff1e, // bx lr
        0x0400_0202,
        FLAGS,
    ]
    .into_iter()
    .enumerate()
    {
        bus.write_word(handler + 4 * i as u32, op).unwrap();
    }
    bus.write_word(FLAGS + 4, handler).unwrap();
    bus.write_half(FLAGS, 5).unwrap();
    bus.write_half(0x0400_0004, 8).unwrap();
    bus.write_half(0x0400_0200, 1).unwrap();
    let mut cpu = Cpu::new();
    cpu.step(&mut bus).unwrap();
    assert_eq!(cpu.pc(), ROM_START);
    assert_eq!(bus.read_half(FLAGS), Ok(4));
    assert_eq!(bus.read_half(0x0400_0208), Ok(1));
    bus.advance(1232 * 160).unwrap();
    for _ in 0..64 {
        cpu.step(&mut bus).unwrap();
        if cpu.pc() == ROM_START + 4 {
            break;
        }
    }
    assert_eq!(cpu.pc(), ROM_START + 4);
    assert_eq!(bus.read_half(FLAGS), Ok(4));
    assert_eq!(bus.read_half(0x0400_0202), Ok(0));
}

#[test]
fn intr_wait_consumes_only_selected_old_flags() {
    let mut bus = Bus::new(&[0xef04_0000]);
    bus.write_half(FLAGS, 7).unwrap();
    let mut cpu = Cpu::new();
    cpu.regs[1] = 6;
    cpu.step(&mut bus).unwrap();
    assert_eq!(cpu.pc(), ROM_START + 4);
    assert_eq!(bus.read_half(FLAGS), Ok(1));
}

#[test]
fn vblank_wait_handler_can_address_check_flags_relative_to_ip() {
    let mut bus = Bus::new(&[0xef05_0000]);
    let handler = 0x0300_0200;
    bus.write_word(FLAGS + 4, handler).unwrap();
    for (index, opcode) in [0xe3a0_0001, 0xe14c_00b8, 0xe1c6_00b0, 0xe12f_ff1e].into_iter().enumerate() {
        bus.write_word(handler + index as u32 * 4, opcode).unwrap();
    }
    bus.write_half(0x0400_0004, 8).unwrap();
    bus.write_half(0x0400_0200, 1).unwrap();
    let mut cpu = Cpu::new();
    cpu.regs[6] = 0x0400_0202;
    cpu.regs[12] = 0x1234;
    cpu.step(&mut bus).unwrap();
    bus.advance(1232 * 160).unwrap();
    for _ in 0..64 {
        cpu.step(&mut bus).unwrap();
        if cpu.pc() == ROM_START + 4 { break; }
    }
    assert_eq!(cpu.pc(), ROM_START + 4);
    assert_eq!(cpu.regs[12], 0x1234);
}
