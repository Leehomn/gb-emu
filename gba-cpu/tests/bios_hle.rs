use gba_cpu::{Bus, Cpu, ROM_START};

const FLAGS: u32 = 0x0300_7ff8;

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
