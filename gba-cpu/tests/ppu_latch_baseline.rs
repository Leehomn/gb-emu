//! 固定 b149c91 的逐行输出。只在确认画面变化原因后人工复核常量。
use gba_cpu::{Bus, Cpu, HEIGHT, WIDTH};

const IO: u32 = 0x0400_0000;
const PAL: u32 = 0x0500_0000;
const VRAM: u32 = 0x0600_0000;

fn cartridge(mode: u32) -> (Cpu, Bus) {
    // 六个小卡带分别写入显示控制，再原地等待。测试在开机前布置图像，
    // 在 VBlank 改变视点，避免依赖外部卡带、存档和宿主时钟。
    let layers = [0x0f00, 0x0700, 0x0c00, 0x0400, 0x0400, 0x0400];
    let display = layers[mode as usize] | mode;
    let mut bus = Bus::new(&[
        0xe59f_0008, 0xe59f_1008, 0xe1c0_10b0, 0xeaff_fffe, IO, display,
    ]);
    for i in 0..256u32 {
        bus.write_half(PAL + 2 * i, ((i * 0x427) & 0x7fff) as u16).unwrap();
    }
    // 低地址同时充当图块图案和位图。两页内容不同，保留透明索引。
    for i in 0..0xa000u32 {
        let value = (i * 37 ^ (i >> 3) * 179) as u16;
        bus.write_half(VRAM + 2 * i, if i % 5 == 0 { 0 } else { value }).unwrap();
    }
    if mode < 3 {
        for bg in 0..4 {
            let affine = mode == 2 || (mode == 1 && bg == 2);
            let block = 24 + bg;
            let depth = if bg % 2 == 1 { 0x80 } else { 0 };
            bus.write_half(IO + 8 + bg * 2, ((block << 8) | depth | bg) as u16).unwrap();
            for i in 0..1024u32 {
                // 普通图块包括水平和垂直翻转、不同调色板，仿射图块按字节编号。
                let entry = if affine { i * 257 + bg } else {
                    (i % 64) | ((i & 3) << 10) | ((i & 15) << 12)
                };
                bus.write_half(VRAM + block * 2048 + i * 2, entry as u16).unwrap();
            }
        }
    }
    (Cpu::new(), bus)
}

fn snapshots(mode: u32) -> [u64; 3] {
    let (mut cpu, mut bus) = cartridge(mode);
    std::array::from_fn(|frame| {
        if frame != 0 {
            for bg in 0..4 {
                bus.write_half(IO + 0x10 + bg * 4, (frame * 5 + bg as usize * 3) as u16).unwrap();
            }
            for offset in [0x28, 0x38] {
                bus.write_word(IO + offset, (frame as u32 * 3) << 8).unwrap();
            }
            if mode >= 4 {
                bus.write_half(IO, 0x0400 | mode as u16 | ((frame as u16 & 1) << 4)).unwrap();
            }
        }
        cpu.run_frame(&mut bus).unwrap();
        let rgb = bus.scanout_rgb();
        assert_eq!(rgb.len(), WIDTH * HEIGHT * 3);
        assert!(rgb.chunks_exact(3).any(|pixel| pixel != &rgb[..3]));
        // FNV-1a 逐字节计算，与宿主字节序和标准库哈希实现无关。
        rgb.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &v| {
            (h ^ u64::from(v)).wrapping_mul(0x100_0000_01b3)
        })
    })
}

#[test]
fn scanout_modes_0_to_5() {
    let expected: [[u64; 3]; 6] = [
        [0x1eb5cfff203a2527, 0xa32598a480f956c1, 0x6afdfae5875342f9],
        [0xe38f2b89af2a7fa4, 0xd45655701789054b, 0x20854e66843f422b],
        [0xe53e71305a9ae549, 0x102497f37bc96fa3, 0x499365c08985ded7],
        [0x55414eff6dc2d2d1, 0x2dc7108ea7673c7e, 0x919093d3ec8eff18],
        [0x6ce5d062016f496e, 0xfa4846cf1284dc01, 0xdc31a2c380f1cb64],
        [0x8c0a24e9d1ed4e35, 0x8de2bb114615fd01, 0x2a4825e43d078047],
    ];
    for (mode, expected) in expected.iter().enumerate() {
        let actual = snapshots(mode as u32);
        for frame in 0..3 {
            assert_eq!(actual[frame], expected[frame], "Mode {mode} 第 {} 帧", frame + 1);
        }
    }
}
