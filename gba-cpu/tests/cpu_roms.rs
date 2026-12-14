use gba_cpu::{Bus, Cpu};

const CULT_BIOS: &str = "target/cult-gba-bios.bin";
const EMI_BIOS: &str = "target/emibios-0.2.2.bin";

enum Boot<'a> {
    External(&'a str),
    Direct,
    Builtin,
}

fn suite_result(index: usize, name: &str, bios_path: &str) -> (u32, u32) {
    run_suite(index, name, Boot::External(bios_path))
}

fn run_suite(index: usize, name: &str, boot: Boot<'_>) -> (u32, u32) {
    let rom = std::fs::read("target/mgba-suite.gba").expect("mGBA 套件缺失，见 README");
    let mut bus = Bus::from_rom(rom).unwrap();
    let (bios_path, mut cpu) = match boot {
        Boot::External(path) => {
            let bios = std::fs::read(path)
                .unwrap_or_else(|err| panic!("无法读取 BIOS {path}，见 README：{err}"));
            bus.load_bios(bios).unwrap();
            (path, Cpu::from_reset())
        }
        Boot::Direct => ("直接 HLE", Cpu::skip_bios(&mut bus)),
        Boot::Builtin => {
            bus.load_builtin_bios().unwrap();
            ("内置实验镜像", Cpu::from_reset())
        }
    };
    // 各启动路径的耗时不同，等到菜单出现再发送按键。
    let mut menu_ready = false;
    for frame in 1..=450 {
        cpu.run_frame(&mut bus).unwrap();
        if frame >= 80
            && (0..20).any(|row| suite_text_row(&bus, row).trim_start().starts_with(">Memory tests"))
        {
            menu_ready = true;
            break;
        }
    }
    assert!(
        menu_ready,
        "mGBA 菜单未在预算内出现，BIOS={bios_path}，PC={:08X}",
        cpu.pc()
    );
    for _ in 0..index {
        press(&mut cpu, &mut bus, 1 << 7);
    }
    press(&mut cpu, &mut bus, 1);

    // 该 ROM 把字符编号放在 BG1 的地图中，可直接读取屏幕上的分数。
    for _ in 0..900 {
        cpu.run_frame(&mut bus).unwrap();
        let title = suite_text_row(&bus, 1);
        if let Some((passes, total)) = title.strip_prefix(name).and_then(|s| s.trim().split_once('/')) {
            if name == "Timing tests" {
                if let Some(path) = std::env::var_os("GBA_TIMING_LOG") {
                    let log = bus.sram().split(|&b| b == 0 || b == 0xff).next().unwrap();
                    std::fs::write(path, log).expect("写入时序 SRAM 日志失败");
                }
            }
            return (passes.trim().parse().unwrap(), total.trim().parse().unwrap());
        }
    }
    panic!("{name} 未在预算内显示分数，PC={:08X}", cpu.pc());
}

fn suite_text_row(bus: &Bus, row: u32) -> String {
    (0..30)
        .map(|column| {
            let tile = bus.read_half(0x0600_0800 + 64 * row + 2 * column).unwrap() & 1023;
            char::from_u32(u32::from(tile) + 32).unwrap()
        })
        .collect()
}

fn press(cpu: &mut Cpu, bus: &mut Bus, key: u16) {
    bus.set_keys(key);
    cpu.run_frame(bus).unwrap();
    bus.set_keys(0);
    for _ in 0..3 {
        cpu.run_frame(bus).unwrap();
    }
}

#[test]
#[ignore = "需下载公开显存时序测试 ROM 和开源替代 BIOS，见 README"]
fn hardware_rom_measures_bitmap_background_vram_stalls() {
    for (mode, menu_down) in [(3, 2), (4, 3), (5, 4)] {
        let mut keys = vec![1 << 7; menu_down];
        keys.push(1);
        let stalls = vram_stall_positions(&keys);
        println!("Mode {mode}：测量 1231 个位置，记录 {} 个等待点", stalls.len());
        assert_eq!(stalls, (35..=1003).step_by(4).collect::<Vec<_>>(), "Mode {mode} 的等待位置有变化");
    }
}

#[test]
#[ignore = "需下载公开显存时序测试 ROM 和开源替代 BIOS，见 README"]
fn hardware_rom_measures_affine_background_vram_stalls() {
    for (label, option, phases) in [("BG2", 0, 0b1100), ("BG3", 1, 0b0011), ("BG2 + BG3", 2, 0b1111)] {
        let mut keys = vec![1 << 7, 1];
        keys.extend(std::iter::repeat_n(1 << 7, option));
        keys.push(1);
        let stalls = vram_stall_positions(&keys);
        println!("Mode 2 {label}：测量 1231 个位置，记录 {} 个等待点", stalls.len());
        let expected: Vec<_> = (32..1006).filter(|dot| phases & (1 << (dot % 4)) != 0).collect();
        assert_eq!(stalls, expected, "Mode 2 {label} 的等待位置有变化");
    }
}

#[test]
#[ignore = "需下载公开显存时序测试 ROM 和开源替代 BIOS，见 README"]
fn hardware_rom_measures_text_background_vram_stalls() {
    for (label, option, scroll, first_map, last_map, data_offsets) in [
        ("BG0 4bpp", 0, 0, 32, 992, &[4, 20][..]),
        ("BG1 8bpp", 5, 0, 33, 993, &[4, 12, 20, 28][..]),
        ("BG2 4bpp", 2, 5, 14, 1006, &[4, 20][..]),
        ("BG3 8bpp", 7, 5, 15, 975, &[4, 12, 20, 28][..]),
        ("BG0 4bpp", 0, 8, 32, 992, &[4, 20][..]),
    ] {
        let mut keys = vec![1];
        keys.extend(std::iter::repeat_n(1 << 7, option));
        keys.push(1);
        keys.extend(std::iter::repeat_n(1 << 4, scroll));
        keys.push(1);
        let stalls = vram_stall_positions(&keys);
        println!("Mode 0 {label} scroll={scroll}：测量 1231 个位置，记录 {} 个等待点", stalls.len());
        let mut expected = Vec::new();
        for map in (first_map..=last_map).step_by(32) {
            expected.push(map);
            if map < 1004 {
                expected.extend(data_offsets.iter().map(|offset| map + offset));
            }
        }
        assert_eq!(stalls.len(), expected.len(), "Mode 0 {label} scroll={scroll}");
        for (actual, expected) in stalls.iter().zip(&expected) {
            assert_eq!(actual, expected, "Mode 0 {label} scroll={scroll} 的等待位置");
        }
    }
}

#[test]
#[ignore = "需下载公开显存时序测试 ROM 和开源替代 BIOS，见 README"]
fn hardware_rom_measures_sprite_bus_stalls() {
    let oam: Vec<_> = [40, 42, 44, 58, 60, 74, 76].into_iter()
        .chain((90..=336).step_by(2)).collect();
    let vram: Vec<_> = (44..=90).step_by(2).collect();
    for (option, expected) in [&oam, &vram, &oam, &vram].into_iter().enumerate() {
        let mut keys = vec![1 << 7; 6];
        keys.push(1);
        keys.extend(std::iter::repeat_n(1 << 7, option));
        keys.push(1);
        let stalls = vram_stall_positions(&keys);
        println!("精灵测试 {option}：测量 1231 个位置，记录 {} 个等待点", stalls.len());
        assert_eq!(&stalls, expected, "精灵测试 {option}");
    }
}

#[test]
#[ignore = "需下载公开显存时序测试 ROM 和开源替代 BIOS，见 README"]
fn hardware_rom_measures_affine_and_clipped_sprite_stalls() {
    for option in [4, 5, 6, 7, 8, 9, 10, 11, 12, 13] {
        let mut keys = vec![1 << 7; 6];
        keys.push(1);
        keys.extend(std::iter::repeat_n(1 << 7, option));
        keys.push(1);
        let stalls = vram_stall_positions(&keys);
        println!("精灵测试 {option}：{} 个等待点，首尾 {:?} / {:?}", stalls.len(), stalls.first(), stalls.last());
        assert!(!stalls.is_empty(), "精灵测试 {option}");
        // 全精灵扫描会跨过行边界，探针在前一行末尾也能遇到争用。
        assert!(stalls.iter().all(|dot| dot % 2 == 0), "精灵测试 {option}");
        if option == 4 || option == 6 {
            assert_eq!(&stalls[..6], &[40, 42, 44, 46, 48, 50]);
            assert_eq!(stalls.len(), 143);
        }
        if option == 5 || option == 7 {
            assert_eq!(stalls.len(), if option == 5 { 48 } else { 96 });
        }
        if option == 9 {
            assert!(stalls.last().unwrap() < &1004);
        }
        if option == 11 {
            assert!(stalls.last().unwrap() >= &1006);
        }
    }
}

#[test]
#[ignore = "需下载公开显存时序测试 ROM 和开源替代 BIOS，见 README"]
fn hardware_rom_measures_display_control_latch() {
    // ROM 读到的计时包含 CPU 轮询。HALT 唤醒和内部周期会改变 DMA 的行内起点。
    // 这些数值是当前模拟器的回归基线，逐拍显存争用由其他 ROM 用例单独校验。
    for (option, expected) in [
        (0, [275, 275, 422, 275]),
        (1, [275, 275, 419, 278]),
        (2, [527, 527, 527, 275]),
        (3, [526, 526, 527, 530]),
    ] {
        let mut keys = vec![1 << 7; 7];
        keys.push(1);
        keys.extend(std::iter::repeat_n(1 << 7, option));
        keys.push(1);
        let (mut cpu, mut bus) = start_video_timing_rom(&keys);
        for _ in 0..10 { cpu.run_frame(&mut bus).unwrap(); }
        let screen_block = (u32::from(bus.read_half(0x0400_0008).unwrap()) >> 8) & 31;
        let screen_map = 0x0600_0000 + screen_block * 0x800;
        let text: String = (0..30).map(|index| {
            let tile = bus.read_half(screen_map + 2 * index).unwrap() & 1023;
            char::from_u32(u32::from(tile)).unwrap()
        }).collect();
        let result: Vec<u16> = text.split_whitespace().map(|value| value.parse().unwrap()).collect();
        println!("显示控制测试 {option}：{result:?}");
        assert_eq!(result, expected);
    }
}

#[test]
#[ignore = "需下载公开显存时序测试 ROM 和开源替代 BIOS，见 README"]
fn hardware_rom_measures_palette_bus_stalls() {
    for (option, expected) in [
        (0, (47..=1003).step_by(4).collect::<Vec<_>>()),
        (9, Vec::new()),
        (10, (49..=1005).step_by(4).collect::<Vec<_>>()),
    ] {
        let mut keys = vec![1 << 7; 5];
        keys.push(1);
        keys.extend(std::iter::repeat_n(1 << 7, option));
        keys.push(1);
        let stalls = vram_stall_positions(&keys);
        println!("调色板测试 {option}：{} 个等待点，首尾 {:?} / {:?}", stalls.len(), stalls.first(), stalls.last());
        assert_eq!(stalls.len(), expected.len());
        assert_eq!(stalls, expected, "调色板测试 {option}");
    }
}

fn vram_stall_positions(keys: &[u16]) -> Vec<i32> {
    let (mut cpu, mut bus) = start_video_timing_rom(keys);
    for _ in 0..1400 {
        if bus.sram()[1230] <= 1 { break; }
        cpu.run_frame(&mut bus).unwrap();
    }
    let result = &bus.sram()[..1231];
    assert!(result.iter().all(|&bit| bit <= 1), "显存测试未导出完整结果，PC={:08X}", cpu.pc());
    // 探针随 HBlank IRQ 启动。第 139 个索引对应目标扫描线第 0 拍。
    // 负拍号表示访问还在上一行。
    const PROBE_LINE_START: i32 = 139;
    result.iter().enumerate()
        .filter_map(|(index, &bit)| (bit == 1).then_some(index as i32 - PROBE_LINE_START))
        .collect()
}

fn start_video_timing_rom(keys: &[u16]) -> (Cpu, Bus) {
    let mut rom = std::fs::read("target/ppu-ram-access-timing.gba").expect("显存测试 ROM 缺失，见 README");
    // 测试程序用 SRAM 输出等待点，但镜像无存档标签。只在内存副本声明。
    rom.extend_from_slice(b"SRAM_V113");
    let bios = std::fs::read("target/cult-gba-bios.bin").expect("开源替代 BIOS 缺失，见 README");
    let mut bus = Bus::from_rom(rom).unwrap();
    bus.load_bios(bios).unwrap();
    let mut cpu = Cpu::from_reset();
    for _ in 0..80 {
        cpu.run_frame(&mut bus).unwrap();
    }
    for &key in keys {
        press(&mut cpu, &mut bus, key);
    }
    (cpu, bus)
}

#[test]
#[ignore = "需下载公开测试 ROM 和开源替代 BIOS，见 README"]
fn mgba_instruction_groups_boot_from_reset_and_pass() {
    for (index, name, expected) in [
        (5, "Shifter tests", 140),
        (6, "Carry tests", 93),
        (7, "Multiply long tests", 72),
    ] {
        let actual = suite_result(index, name, CULT_BIOS);
        assert_eq!(actual, (expected, expected), "{name}");
        println!("{name} {}/{}", actual.0, actual.1);
    }
}

#[test]
#[ignore = "需下载公开测试 ROM 和开源替代 BIOS，见 README"]
fn mgba_timing_score() {
    let (passes, total) = suite_result(2, "Timing tests", EMI_BIOS);
    assert_eq!(total, 2020);
    println!("mGBA 时序分数 {passes}/{total}");
    assert_eq!(passes, total);
}

#[test]
#[ignore = "需下载公开测试 ROM 和开源替代 BIOS，见 README"]
fn mgba_memory_and_bios_scores() {
    for (index, name, minimum, expected_total) in [
        (0, "Memory tests", 1552, 1552),
        (8, "BIOS math tests", 615, 615),
    ] {
        let (passes, total) = suite_result(index, name, EMI_BIOS);
        assert_eq!(total, expected_total);
        println!("{name} {passes}/{total}");
        assert!(passes >= minimum, "{name} 分数低于已验证基线");
    }
}

#[test]
#[ignore = "需下载公开测试 ROM 和开源替代 BIOS，见 README"]
fn mgba_peripheral_and_edge_case_scores() {
    for (index, name, bios_path, minimum, expected_total) in [
        (1, "I/O read tests", EMI_BIOS, 130, 130),
        (3, "Timer count-up tests", CULT_BIOS, 936, 936),
        (4, "Timer IRQ tests", CULT_BIOS, 90, 90),
        (9, "DMA tests", CULT_BIOS, 1244, 1244),
        (10, "SIO register R/W test", CULT_BIOS, 90, 90),
        (11, "SIO timing tests", CULT_BIOS, 4, 4),
        (10, "SIO register R/W test", EMI_BIOS, 90, 90),
        (11, "SIO timing tests", EMI_BIOS, 4, 4),
        (12, "Misc. edge case tests", CULT_BIOS, 12, 12),
    ] {
        let (passes, total) = suite_result(index, name, bios_path);
        assert_eq!(total, expected_total, "{name}");
        println!("{name} {passes}/{total}");
        assert!(passes >= minimum, "{name} 分数低于已验证基线");
    }
}

#[test]
#[ignore = "需公开 mGBA 测试 ROM。单独对照两条 HLE 路径，外部 BIOS 测试仍要求满分"]
fn builtin_bios_matches_direct_hle_scores() {
    for (index, name, total) in [
        (0, "Memory tests", 1552),
        (1, "I/O read tests", 130),
        (2, "Timing tests", 2020),
        (4, "Timer IRQ tests", 90),
        (5, "Shifter tests", 140),
        (6, "Carry tests", 93),
        (7, "Multiply long tests", 72),
        (8, "BIOS math tests", 615),
        (9, "DMA tests", 1244),
    ] {
        check_hle_score(index, name, total);
    }
}

#[test]
#[ignore = "需公开 mGBA 测试 ROM，见 README"]
fn hle_wait_and_serial_scores() {
    for (index, name, total) in [
        (3, "Timer count-up tests", 936),
        (12, "Misc. edge case tests", 12),
        (10, "SIO register R/W test", 90),
        (11, "SIO timing tests", 4),
    ] {
        check_hle_score(index, name, total);
    }
}

fn check_hle_score(index: usize, name: &str, total: u32) {
    let direct = run_suite(index, name, Boot::Direct);
    let builtin = run_suite(index, name, Boot::Builtin);
    println!("{name}：直接 HLE {}/{total}，内置实验镜像 {}/{total}", direct.0, builtin.0);
    assert_eq!(direct, (total, total), "直启 HLE 的 {name} 未满分");
    assert_eq!(builtin, direct, "{name} 两条 HLE 路径出现差异");
}

#[test]
fn halt_accounts_for_the_callers_bus_with_and_without_irq() {
    // 对照 Cult-of-GBA。从按键唤醒请求计到返回后第一条 mov 执行完毕。
    for (origin, waitcnt, masked, enabled) in [
        (0x0300_0000, 0, 28, 62),
        (0x0200_0000, 0, 43, 77),
        (gba_cpu::ROM_START, 0, 45, 79),
        (gba_cpu::ROM_START, 0x4317, 39, 73),
    ] {
        for builtin in [false, true] {
            for (ime, expected) in [(0, masked), (1, enabled)] {
                let code = [0xef02_0000, 0xe3a0_4042, 0xeaff_fffe, 0];
                let mut bus = Bus::new(&code);
                if builtin { bus.load_builtin_bios().unwrap(); }
                if origin != gba_cpu::ROM_START {
                    for (i, word) in code.into_iter().enumerate() {
                        bus.write_word(origin + 4 * i as u32, word).unwrap();
                    }
                }
                let mut cpu = Cpu::new();
                cpu.regs[15] = origin;
                bus.write_half(0x0400_0204, waitcnt).unwrap();
                bus.write_half(0x0400_0200, 1 << 12).unwrap();
                bus.write_half(0x0400_0208, ime).unwrap();
                bus.write_half(0x0400_0132, 0x4001).unwrap();
                bus.write_word(0x0300_7ffc, 0x0300_1000).unwrap();
                bus.write_word(0x0300_1000, 0xe12f_ff1e).unwrap(); // bx lr
                for _ in 0..16 { cpu.step(&mut bus).unwrap(); }
                assert_eq!(cpu.regs[4], 0);
                bus.write_half(0x0400_0102, 128).unwrap();
                bus.set_keys(1);
                let mut entered_irq = false;
                for _ in 0..64 {
                    cpu.step(&mut bus).unwrap();
                    if cpu.pc() == 0x18 {
                        entered_irq = true;
                        bus.write_half(0x0400_0202, 1 << 12).unwrap();
                    }
                    if cpu.regs[4] == 0x42 { break; }
                }
                assert_eq!((cpu.regs[4], entered_irq), (0x42, ime == 1));
                assert_eq!(bus.read_half(0x0400_0100), Ok(expected),
                    "调用地址 {origin:08x} WAITCNT={waitcnt:04x} IME={ime} 内置={builtin}");
            }
        }
    }
}
