use gba_cpu::{Bus, Cpu, ROM_START};

fn check_wait(service: u32) {
    let mut bus = Bus::new(&[0xef00_0000 | service << 16, 0xe1a0_0000, 0xe12f_ff1e]);
    let mut cpu = Cpu::new();
    let sp = cpu.regs[13];
    cpu.regs[1] = 2;
    cpu.regs[2] = 0x22334455;
    cpu.regs[3] = 0x66778899;
    cpu.regs[14] = ROM_START + 0x81;
    let frame = [cpu.regs[2], cpu.regs[3], 0xa4, cpu.regs[2], cpu.regs[14]];
    cpu.step(&mut bus).unwrap();
    assert_eq!(cpu.regs[13], sp - 20);
    for (i, word) in frame.into_iter().enumerate() {
        assert_eq!(bus.read_word(sp - 20 + 4 * i as u32).unwrap(), word);
    }

    // 安装 bx lr 回调，经真实 IRQ 向量返回同一条 SWI。
    bus.write_word(0x0300_7ffc, ROM_START + 8).unwrap();
    bus.write_half(0x0400_0200, 1 << 12).unwrap();
    bus.write_half(0x0400_0132, 0x4001).unwrap();
    cpu.regs[2] = 0;
    let wake = |cpu: &mut Cpu, bus: &mut Bus| {
        bus.set_keys(0);
        bus.set_keys(1);
        for _ in 0..32 {
            cpu.step(bus).unwrap();
            if cpu.pc() == 0x18 { break; }
        }
        assert_eq!(cpu.pc(), 0x18);
        bus.write_half(0x0400_0202, 1 << 12).unwrap();
        for _ in 0..16 {
            cpu.step(bus).unwrap();
            if cpu.pc() == ROM_START { break; }
        }
        assert_eq!(cpu.pc(), ROM_START);
        cpu.step(bus).unwrap();
    };
    wake(&mut cpu, &mut bus);
    assert_eq!(cpu.pc(), ROM_START);
    assert_eq!(cpu.regs[13], sp - 20);
    assert_eq!(bus.read_half(0x0400_0208).unwrap(), 1);
    for (i, word) in frame.into_iter().enumerate() {
        assert_eq!(bus.read_word(sp - 20 + 4 * i as u32).unwrap(), word);
    }

    // 写入对应的 BIOS 应答位，两种服务均须一次性释放原栈帧。
    bus.write_half(0x0300_7ff8, if service == 5 { 1 } else { 2 }).unwrap();
    wake(&mut cpu, &mut bus);
    assert_eq!(cpu.pc(), ROM_START + 4);
    assert_eq!(cpu.regs[13], sp);
}

#[test]
fn intrwait_stack() {
    check_wait(4);
}

#[test]
fn vblank_intrwait_stack() {
    check_wait(5);
}
