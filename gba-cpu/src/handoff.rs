//! 可选的汉化开场交接修正。只处理加载器持有的镜像副本。

use crate::cartridge_save::crc32;

struct Patch {
    name: &'static str,
    offset: usize,
    before: &'static [u8],
    after: &'static [u8],
}

// 开场停止 DMA 和定时器后，r0 已为零。关闭 IE，IF 写零不清除其他请求，
// 再从原有字面量载入 080000C4。该段由开场复制至 IWRAM 后执行。
const KIRBY: Patch = Patch {
    name: "卡比梦之泉 CGP",
    offset: 0x800d90,
    before: &[0x04, 0xe0, 0x9f, 0xe5, 0, 0, 0, 0, 0x1e, 0xff, 0x2f, 0xe1],
    after: &[
        0x01, 0x13, 0xa0, 0xe3, // mov r1, #0x04000000
        0x00, 0x02, 0x81, 0xe5, // str r0, [r1, #0x200]
        0x04, 0xf0, 0x1f, 0xe5, // ldr pc, [pc, #-4]
    ],
};

// 两个版本共用同一条分支。回到 080000CC，执行栈和 IRQ 表入口的初始化。
const SONIC: Patch = Patch {
    name: "索尼克战斗 熊组",
    offset: 0xf91dc8,
    before: &0xeac1_b8c4u32.to_le_bytes(),
    after: &0xeac1_b8bfu32.to_le_bytes(),
};

impl Patch {
    fn apply(&self, rom: &mut [u8]) -> Option<&'static str> {
        let target = rom.get_mut(self.offset..self.offset + self.before.len())?;
        if target != self.before {
            return None;
        }
        target.copy_from_slice(self.after);
        Some(self.name)
    }
}

/// 显式启用时才调用。必须同时匹配游戏码、长度、整份镜像 CRC32 和交接原指令。
/// 返回实际命中的补丁名。普通 Bus::from_rom 不会自动执行此操作。
pub fn apply_handoff_patch(rom: &mut [u8]) -> Option<&'static str> {
    let patch = match (rom.get(0xac..0xb0), rom.len()) {
        (Some(b"A7KJ"), 8_716_032) if crc32(rom) == 0xf1e1_dac9 => KIRBY,
        (Some(b"BSBJ"), 16_777_216) if matches!(crc32(rom), 0x4ff5_b39d | 0x1a59_56b3) => SONIC,
        _ => return None,
    };
    patch.apply(rom)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrong_build_with_same_header_and_instructions_is_untouched() {
        assert_eq!(apply_handoff_patch(&mut []), None);
        for (code, len, patch) in [(b"A7KJ", 8_716_032, KIRBY), (b"BSBJ", 16_777_216, SONIC)] {
            let mut rom = vec![0; len];
            rom[0xac..0xb0].copy_from_slice(code);
            rom[patch.offset..patch.offset + patch.before.len()].copy_from_slice(patch.before);
            let original = rom.clone();
            assert_eq!(apply_handoff_patch(&mut rom), None);
            assert_eq!(rom, original);
        }
    }

    #[test]
    fn change_only_expected_instructions_once() {
        for patch in [KIRBY, SONIC] {
            let end = patch.offset + patch.before.len();
            let mut rom = vec![0x55; end + 4];
            assert_eq!(patch.apply(&mut rom[..end - 1]), None);
            assert_eq!(patch.apply(&mut rom), None);
            rom[patch.offset..end].copy_from_slice(patch.before);
            assert_eq!(patch.apply(&mut rom), Some(patch.name));
            assert_eq!(&rom[patch.offset..end], patch.after);
            assert_eq!(rom[patch.offset - 1], 0x55);
            assert_eq!(&rom[end..], &[0x55; 4]);
            assert_eq!(patch.apply(&mut rom), None);
        }
    }
}
