use gba_cpu::{Bus, Cpu, Fault, ROM_START, TRACE_CAP};

const NOP: u32 = 0xe1a00000;
// cond=NV 已按「条件恒假」跳过，0xFFFFFFFF 不再是未支持指令。
// LDMIA r15!（Rn = PC）在 ARM7TDMI 上是不可预测编码，仍是稳定的 Unsupported 样本。
const BAD: u32 = 0xe81f_0000;

#[test]
fn disabled_keeps_no_history() {
    let mut bus = Bus::new(&[NOP, BAD]);
    let mut cpu = Cpu::new();
    cpu.step(&mut bus).unwrap();
    assert_eq!(cpu.step(&mut bus), Err(Fault::Unsupported(BAD)));
    assert!(cpu.last_trace().is_empty());
    cpu.enable_trace();
    assert!(cpu.last_trace().is_empty());
}

#[test]
fn captures_pre_step_state_across_arm_thumb_exchange() {
    let mut bus = Bus::new(&[0xe12fff10, 0x21002000]);
    let mut cpu = Cpu::new();
    cpu.regs[0] = ROM_START + 5;
    cpu.regs[14] = 123;
    cpu.enable_trace();
    cpu.step(&mut bus).unwrap();
    cpu.enable_trace();
    cpu.step(&mut bus).unwrap();
    cpu.step(&mut bus).unwrap();
    let trace = cpu.last_trace();
    assert_eq!(trace.len(), 3);
    assert_eq!(
        (trace[0].width, trace[0].instruction),
        (4, Some(0xe12fff10))
    );
    assert_eq!((trace[1].width, trace[1].instruction), (2, Some(0x2000)));
    assert_eq!(
        (trace[2].pc, trace[2].instruction),
        (ROM_START + 6, Some(0x2100))
    );
    assert_eq!(
        [trace[0].cpsr, trace[1].cpsr, trace[2].cpsr],
        [0x1f, 0x3f, 0x4000003f]
    );
    assert!(
        trace
            .iter()
            .all(|e| e.lr == 123 && e.sp == cpu.regs[13] && e.fault.is_none())
    );
}

#[test]
fn latest_window_is_ordered_after_each_step() {
    let mut bus = Bus::new(&[NOP; 220]);
    let mut cpu = Cpu::new();
    cpu.enable_trace();
    for count in 1usize..=220 {
        cpu.step(&mut bus).unwrap();
        let start = count.saturating_sub(TRACE_CAP);
        assert_eq!(cpu.last_trace().len(), count - start);
        for (index, entry) in (start..count).zip(cpu.last_trace()) {
            assert_eq!(entry.pc, ROM_START + 4 * index as u32);
        }
    }
}

#[test]
fn unsupported_preserves_history_and_execution_matches_untraced_cpu() {
    let program = [0xe2900001, NOP, BAD];
    let (mut a, mut b) = (Cpu::new(), Cpu::new());
    let (mut x, mut y) = (Bus::new(&program), Bus::new(&program));
    a.enable_trace();
    for _ in program {
        assert_eq!(a.step(&mut x), b.step(&mut y));
        assert_eq!(a.regs, b.regs);
    }
    let t = a.last_trace();
    assert_eq!(t.len(), 3);
    assert_eq!(t[0].instruction, Some(program[0]));
    assert_eq!(t[1].fault, None);
    assert_eq!(
        (t[2].pc, t[2].instruction, t[2].fault),
        (a.pc(), Some(BAD), Some(Fault::Unsupported(BAD)))
    );
}

#[test]
fn retries_and_successes_continue_after_fault() {
    let mut program = [NOP; 150];
    program[0] = BAD;
    let mut bus = Bus::new(&program);
    let mut cpu = Cpu::new();
    cpu.enable_trace();
    for _ in 0..70 {
        assert_eq!(cpu.step(&mut bus), Err(Fault::Unsupported(BAD)));
    }
    cpu.regs[15] += 4;
    for _ in 0..140 {
        cpu.step(&mut bus).unwrap();
    }
    assert_eq!(cpu.last_trace().len(), 64);
    assert!(cpu.last_trace().iter().all(|e| e.fault.is_none()));
    assert_eq!(cpu.last_trace()[63].pc, ROM_START + 140 * 4);
}

#[test]
fn missing_fetch_records_width_and_address() {
    let mut cpu = Cpu::new();
    let mut bus = Bus::new(&[]);
    cpu.regs[15] = 0x01000000;
    cpu.enable_trace();
    assert_eq!(cpu.step(&mut bus), Err(Fault::Unmapped(cpu.pc())));
    let entry = &cpu.last_trace()[0];
    assert_eq!(
        (entry.width, entry.instruction, entry.fault),
        (4, None, Some(Fault::Unmapped(cpu.pc())))
    );
}
