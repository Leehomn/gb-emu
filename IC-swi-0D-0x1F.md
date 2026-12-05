# IC-a · 无 BIOS 模式的 MidiKey2Freq 与 GetBiosChecksum

## 0x1F 的寄存器契约

GBATEK 原文列出 “r0 WaveData* wa”、“r1 u8 mk”、“r2 u8 fp” 和返回值 “r0 u32”。WaveData 的前两个字段各占 16 位，随后是 “u32 freq”。因此应从指针加 4 的位置读整个字。只读加 6 的半字会丢掉频率的低 16 位。[GBATEK，BIOS Sound Functions](https://mgba-emu.github.io/gbatek/#bios-sound-functions)

`r1` 是 MIDI 键号。微调 `r2` 的单位是半音的 1/256，0 表示无微调，128 表示半个半音；256 已超出参数的 u8 范围。函数计算并返回声道的频率值，由调用方写入声道结构。文档没有列出音频寄存器写入副作用。[GBATEK，MidiKey2Freq](https://mgba-emu.github.io/gbatek/#swi-1fh-gba---midikey2freq)

## 整数实现与手算

GBATEK 给出了波形头频率与采样率、原始键号之间的指数关系。mGBA 的 HLE 用浮点指数求近似值。本次实现按零售 BIOS 的定点运算取整。可在公开反汇编的 SWI 表中查到入口 `0x18D9`（Thumb），半音索引表位于 `0x3104`。[mGBA HLE](https://github.com/mgba-emu/mgba/blob/master/src/gba/bios.c) · [GBA BIOS 反汇编](https://github.com/camthesaxman/gba_bios/blob/master/asm/bios.s)

按文档参数宽度取键号和微调的低 8 位。键号超过 178 时使用键 178、微调 255。对键号 k，取第 `k % 12` 个半音系数，再右移 `14 - k / 12` 位得到 A。对下一键同样得到 B。插值系数为 `A + ((B - A) * fine >> 8)`，返回波形频率与该系数之积的高 32 位。两个中间乘积均用无符号 64 位保存。波形指针使用回绕加法和现有 ARM 字加载方法。算法只除以常数，没有零除数输入，也无需沿用 Div 的自旋规则。

| 输入频率 | 键号 | 微调 | 手算结果 |
|---:|---:|---:|---|
| 0x12345 | 168 | 0 | 系数为 0x80000000，即 1/2，向下取整得 0x91A2 |
| 0x12345 | 156 | 0 | 下降一个八度，系数为 1/4，得 0x48D1 |
| 65536 | 0 | 0 | 1/2 再右移 14 位，65536 / 32768 = 2 |
| 65536 | 168 | 128 | 系数为 0x80000000 + floor(0x079C7C97 / 2) = 0x83CE3E4B，取高 16 位得 33742 |
| 0 | 178 | 255 | 频率乘积为 0 |

## 0x0D 的结论

采用 **(c) 保留 Unsupported**。零售 BIOS 逐字累加自身 16 KiB 内容。mGBA 的无 BIOS 分支直接返回零售 GBA 的已知值 `0xBAAE187F`，并设置 `r1 = 1`、`r3 = 0x4000`。其头文件还列出 DS 和调试 BIOS 的不同校验和，选择常量也就选择了模拟的 BIOS 版本。[mGBA 分派代码](https://github.com/mgba-emu/mgba/blob/master/src/gba/bios.c) · [mGBA 校验和定义](https://github.com/mgba-emu/mgba/blob/master/include/mgba/internal/gba/bios.h)

NanoBoyAdvance 要求提供 BIOS 文件，可以使用真机 BIOS 或替代 BIOS。加载器在文件缺失时返回 CannotFindFile，检查长度为 0x4000 后才交给模拟核心。它通过所加载的 BIOS 执行服务，没有可借用的无 BIOS 校验和返回值。[NanoBoyAdvance 使用说明](https://github.com/nba-emu/NanoBoyAdvance#readme) · [BIOS 加载器](https://github.com/nba-emu/NanoBoyAdvance/blob/master/src/platform/core/src/loader/bios.cc)

本仓库的 bios_copy 测试 unknown_thumb_swi_still_faults 明确要求 Thumb 指令 0xDF0D 返回 Unsupported。无 BIOS 模式缺少可求和的映像，也没有指定要模拟某个 BIOS 版本。保留该行为符合现有契约。选择返回 0 同样缺少依据。

## 测试

新增 gba-cpu/tests/bios_midi.rs，覆盖四项：

- whole_octaves_use_the_full_frequency_word 验证完整字读取、八度和键号 0。
- fine_pitch_interpolates_between_semitones 验证半音中点和微调的低八位。
- zero_frequency_and_maximum_arguments 验证零频率、全 1 参数和键号上限。
- thumb_swi_returns_frequency 执行 Thumb 指令 0xDF1F，验证 IWRAM 中的 64000 返回 32000。

在 master 的 590e35c 工作区执行验收。该工作区已有其他未提交改动及 trace 测试，因此总数高于任务书的基线加四。上述四项全部通过。

| 验收命令 | 结果 |
|---|---|
| `cargo test --offline --manifest-path gba-cpu/Cargo.toml` | 206 通过，0 失败，18 忽略 |
| `cargo build --release --offline --manifest-path gba-cpu/Cargo.toml` | 成功，退出码 0 |
