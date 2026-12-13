use gba_cpu::{Bus, Cpu, ROM_START};

const SRC: u32 = 0x0200_1000;
const DST: u32 = 0x0300_0100;

fn setup(service: u32, args: [u32; 4]) -> (Cpu, Bus) {
    let mut cpu = Cpu::new();
    cpu.regs[..4].copy_from_slice(&args);
    (cpu, Bus::new(&[0xef00_0000 | service << 16]))
}

fn math(service: u32, a: i32, b: i32) -> Cpu {
    let (mut cpu, mut bus) = setup(service, [a as u32, b as u32, 0, 0]);
    cpu.step(&mut bus).unwrap();
    cpu
}

#[test]
fn signed_division_and_reversed_operands() {
    for (a, b, q, r) in [
        (-1234, 10, -123i32, -4),
        (7, -2, -3, 1),
        (-7, -2, 3, -1),
        (7, 2, 3, 1),
        (i32::MIN, -1, i32::MIN, 0),
    ] {
        for cpu in [math(6, a, b), math(7, b, a)] {
            assert_eq!(
                (cpu.regs[0] as i32, cpu.regs[1] as i32, cpu.regs[3]),
                (q, r, q.unsigned_abs())
            );
        }
    }
}

#[test]
fn division_by_zero_stalls_only_when_normalization_loops() {
    for n in [0i32, 1, -1, 2, -2, i32::MIN] {
        for (service, a, b) in [(6, n, 0), (7, 0, n)] {
            let cpu = math(service, a, b);
            if n.unsigned_abs() > 1 {
                assert_eq!(cpu.pc(), ROM_START);
            } else {
                assert_eq!(cpu.pc(), ROM_START + 4);
                assert_eq!(cpu.regs[0] as i32, if n < 0 { -1 } else { 1 });
                assert_eq!(cpu.regs[1] as i32, n);
                assert_eq!(cpu.regs[3], 1);
            }
        }
    }
}

#[test]
fn sqrt_floors_unsigned_inputs() {
    for (n, root) in [(0, 0), (15, 3), (16, 4), (17, 4), (-1, 65535)] {
        assert_eq!(math(8, n, 0).regs[0], root);
    }
}

#[test]
fn arctangents_use_fixed_point_and_wrap_at_one_turn() {
    for (t, angle) in [(0, 0), (0x4000, 0x2000), (-0x4000, -0x2000)] {
        assert_eq!(math(9, t, 0).regs[0] as i32, angle);
    }
    for (x, y, a) in [
        (0, 0, 0),
        (1, 0, 0),
        (1, 1, 0x2000),
        (0, 1, 0x4000),
        (-1, 1, 0x6000),
        (-1, 0, 0x8000),
        (-1, -1, 0xa000),
        (0, -1, 0xc000),
        (1, -1, 0xe000),
    ] {
        assert_eq!(math(10, x, y).regs[0], a);
    }
}

#[test]
fn bg_affine_array_includes_signed_origins_and_padding() {
    let (mut cpu, mut bus) = setup(14, [SRC, DST, 3, 0]);
    for (i, angle) in [0, 0x40ff, 0x2000].into_iter().enumerate() {
        let src = SRC + 20 * i as u32;
        bus.write_word(src, (-512i32) as u32).unwrap();
        bus.write_word(src + 4, 768).unwrap();
        bus.write_word(src + 8, 0x0003_fffe).unwrap();
        bus.write_word(src + 12, 0x0100_0100).unwrap();
        bus.write_word(src + 16, 0xbeef_0000 | angle).unwrap();
    }
    cpu.step(&mut bus).unwrap();
    for (i, matrix) in [[256, 0, 0, 256], [0, -256, 256, 0], [181, -181, 181, 181]]
        .into_iter()
        .enumerate()
    {
        let dst = DST + 16 * i as u32;
        for (j, &v) in matrix.iter().enumerate() {
            assert_eq!(bus.read_half(dst + 2 * j as u32), Ok(v as u16));
        }
        assert_eq!(
            bus.read_word(dst + 8),
            Ok((-512 + 2 * matrix[0] - 3 * matrix[1]) as u32)
        );
        assert_eq!(
            bus.read_word(dst + 12),
            Ok((768 + 2 * matrix[2] - 3 * matrix[3]) as u32)
        );
    }
}

#[test]
fn obj_affine_byte_stride_spans_multiple_structures() {
    for stride in [2, 8, 16] {
        let (mut cpu, mut bus) = setup(15, [SRC, DST, 2, stride]);
        for offset in [0, 8] {
            bus.write_word(SRC + offset, 0x0200_0100).unwrap();
            bus.write_word(
                SRC + offset + 4,
                if offset == 0 { 0xbeef_0000 } else { 0x4000 },
            )
            .unwrap();
        }
        for i in 0..8 * stride {
            bus.write_byte(DST + i, 0xaa).unwrap();
        }
        cpu.step(&mut bus).unwrap();
        for (i, v) in [256, 0, 0, 512, 0, -256, 512, 0].into_iter().enumerate() {
            let dst = DST + stride * i as u32;
            assert_eq!(bus.read_half(dst), Ok(v as u16));
            if stride > 2 {
                assert_eq!(bus.read_half(dst + 2), Ok(0xaaaa));
            }
        }
    }
}

#[test]
fn unpack_field_order_offsets_and_word_writes() {
    for (from, to, len, src, offset, expected) in [
        (1, 4, 1, 0x81, 2, 0x3000_0003),
        (2, 8, 1, 0xe4, 0x8000_0001, 0x0403_0201),
        (4, 16, 1, 0xab, 0, 0x000a_000b),
        (8, 32, 1, 0x80, 1, 129),
        (8, 8, 3, 0, 0, 0xdead_beef),
    ] {
        let info = SRC + 16;
        let (mut cpu, mut bus) = setup(16, [SRC, DST, info, 0]);
        bus.write_word(info, len | from << 16 | to << 24).unwrap();
        bus.write_word(info + 4, offset).unwrap();
        bus.write_word(SRC, src).unwrap();
        bus.write_word(DST, 0xdead_beef).unwrap();
        cpu.step(&mut bus).unwrap();
        assert_eq!(bus.read_word(DST), Ok(expected));
    }
}

#[test]
fn ram_reset_respects_mask_stack_and_save_area() {
    let addresses = [SRC, DST, 0x0500_0000, 0x0601_7ffc, 0x0700_03fc, 0x0300_7dfc];
    for mask in [0, 1, 2, 4, 8, 16, 255] {
        let (mut cpu, mut bus) = setup(1, [mask, 0, 0, 0]);
        for a in addresses.into_iter().chain([0x0300_7e00]) {
            bus.write_word(a, u32::MAX).unwrap();
        }
        cpu.step(&mut bus).unwrap();
        for (a, bit) in addresses.into_iter().zip([1, 2, 4, 8, 16, 2]) {
            assert_eq!(
                bus.read_word(a),
                Ok(if mask & bit != 0 { 0 } else { u32::MAX })
            );
        }
        assert_eq!(bus.read_word(0x0300_7e00), Ok(u32::MAX));
        assert_eq!(bus.read_half(0x0400_0000), Ok(0x80));
    }
}

#[test]
fn soft_reset_selects_boot_target_before_clearing_stack() {
    for (flag, target) in [(0, ROM_START), (0xff, 0x0200_0000)] {
        let (mut cpu, mut bus) = setup(0, [1, 2, 3, 4]);
        bus.write_byte(0x0300_7ffa, flag).unwrap();
        bus.write_word(0x0300_7ffc, u32::MAX).unwrap();
        bus.write_word(0x0300_7dfc, u32::MAX).unwrap();
        cpu.step(&mut bus).unwrap();
        assert_eq!(cpu.regs[..13], [0; 13]);
        assert_eq!(cpu.regs[13..], [0x0300_7f00, target, target]);
        assert_eq!(bus.read_word(0x0300_7ff8), Ok(0));
        assert_eq!(bus.read_word(0x0300_7ffc), Ok(0));
        assert_eq!(bus.read_word(0x0300_7dfc), Ok(u32::MAX));
    }
}

#[test]
fn atan_uses_full_registers_and_returns_polynomial_terms() {
    for (input, expected) in [
        (0x3fff, [0x1fff, 0xffff_c002, 0x8001]),
        (0x10000, [0xffff_a2f9, 0, 0xa2f9]),
        (-1, [u32::MAX, 0, 0xa2f9]),
    ] {
        let r = math(9, input, 17).regs;
        assert_eq!([r[0], r[1], r[3]], expected);
    }
}

#[test]
fn atan2_preserves_axis_input_and_handles_wrapped_ratios() {
    for (x, y, angle, r1) in [
        (0x8000, 0, 0, 0),
        (0, 3, 0x4000, 3),
        (-1, 1, 0x6000, 0xffff_c000),
        (1, 3, 0x32e5, 0xffff_f8e4),
        (i32::MIN, 1, 0x4000, 0),
        (0x4000_0000, -16, 0x10000, 0),
    ] {
        let (mut cpu, mut bus) = setup(10, [x as u32, y as u32, 42, 0]);
        cpu.step(&mut bus).unwrap();
        assert_eq!(cpu.regs[..4], [angle, r1, 42, 0x170]);
    }
}

#[test]
fn sqrt_returns_the_last_average_and_quotient() {
    for (n, expected) in [
        (0, [0, 0, 1]),
        (3, [1, 2, 3]),
        (255, [15, 16, 17]),
        (-1, [65535, 65536, 65537]),
    ] {
        let r = math(8, n, 17).regs;
        assert_eq!([r[0], r[1], r[3]], expected);
    }
}

// 在卡带首条 ARM 指令前启用定时器 0，取返回到下一条指令时的读数。
// 这些独立样本来自同一配置的 emibios 0.2.2，涵盖归一化、迭代和不同乘数。
fn timed_service(service: u32, args: [u32; 3], builtin: bool) -> u16 {
    let (mut cpu, mut bus) = setup(service, [args[0], args[1], args[2], 0]);
    if builtin { bus.load_builtin_bios().unwrap(); }
    bus.write_half(0x0400_0102, 0x80).unwrap();
    for _ in 0..3 {
        cpu.step(&mut bus).unwrap();
        if cpu.pc() == ROM_START + 4 { return bus.read_half(0x0400_0100).unwrap(); }
    }
    panic!("服务 {service} 未返回");
}

#[test]
fn swi_timer_tracks_operands_on_both_hle_paths() {
    for (service, a, b, ticks) in [
        (6, 1, 2, 90), (6, 5, 1, 111), (6, 6, 1, 116), (7, 1, 6, 119),
        (8, 0, 0, 119), (8, 1, 0, 100), (8, 3, 0, 133), (8, u32::MAX, 0, 618),
        (9, 0, 0, 119), (9, 0x3fff, 0, 121), (9, 0x10000, 0, 123),
    ] {
        for builtin in [false, true] {
            assert_eq!(timed_service(service, [a, b, 0], builtin), ticks, "服务 {service} 输入 {a}、{b}");
        }
    }
}

#[test]
fn fast_set_timer_distinguishes_fill_and_eight_word_blocks() {
    for (mode, ticks) in [
        (0, 105), (8, 177), (9, 240), (16, 240),
        (0x0100_0008, 142), (0x0100_0010, 155),
    ] {
        for builtin in [false, true] {
            assert_eq!(timed_service(12, [SRC, DST, mode], builtin), ticks, "模式 {mode:x}");
        }
    }
}
