# GBA 模拟器核心

这是用 Rust 自研的 GBA 学习项目。最小演示执行四条 ARM 指令，把工作内存里的 7 和 5 相加，再写回 12。

在本目录运行：

```powershell
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
cargo run --offline --locked
cargo test --offline --locked
```

程序从卡带窗口 `0x08000000` 取指，`r3` 指向工作内存 `0x02000000`。两次 LDR 读入 r0 和 r1，ADD 写入 r2，STR 把 r2 写到 `0x02000008`。这个演示里的 ARM 指令顺序执行，取指地址每条前进 4 字节。

## 批量启动验收

在本目录运行以下命令。批量脚本从每个 ZIP 读取唯一的非空 .gba 文件，忽略 0 字节占位文件，校验解压结果的长度与 CRC32。空包和含多个非空镜像的包仍报解压失败。脚本也接受独立镜像。并行数默认 1，可用 --jobs 调整。为保留历史截图，每轮使用新的输出目录。

```powershell
cargo build --release --offline --locked --bin gba-cpu
python -X utf8 -B ../tools/test_batch_probe_gba.py
python -X utf8 -B ../tools/batch_probe_gba.py D:/gba-roms-459 --jobs 16 --compare-scanout --out "../target/gba-probe-$(Get-Date -Format yyyyMMdd-HHmmss)"
```

对《F-Zero 极速传说》TGB 版的已知损坏包，脚本先核对整包 SHA-256，只在内存中去掉 646 个重复块，再核对还原后 ZIP 的 SHA-256。唯一镜像必须为 16 MiB 且 CRC32 等于 B366EE47。原 ZIP 保持原样，其他损坏包不套用此规则。

命令行 `--frames` 默认仍按帧末寄存器和显存即时重绘。附加 `--scanout 逐行.ppm` 可在同一次运行中另存按扫描线绘制的画面，与桌面版和网页版同源。两份文件使用不同的新路径。画面在帧内发生变化时，截图可能不同。

```powershell
cargo run --offline --locked --release --bin gba-cpu -- --frames 样本.gba 1000 预览.ppm --scanout 逐行.ppm
```

批量参数 `--compare-scanout` 同时生成即时预览的 `summary.md` 和逐扫描线的 `scanout/summary.md`。两种画面共享模拟运行，各自判定通过与恢复。省略该参数时只生成即时预览。

默认按第 1000 帧统计。退出码为 0、P6 截图有效且至少两色才算通过。仅当任一取图方式在第 1000 帧得到有效单色画面时，脚本从头运行到第 1010、1200、1800、2400 帧，另存带帧号的截图。四次补采都要有效，至少两次多色且第 2400 帧多色，才计入恢复。黑色、白色及其他单色样本共用同一规则。报告分列原成绩与复核后合计，明细的成功列和耗时均对应首次运行。自定义其他帧数时不补采。与旧版三次补采报告对比时，先核对第 1000 帧成绩，再单独核对补采变化。通过只说明出现过多色画面，无法证明全程可玩。

### 可选的汉化开场兼容模式

`--compat-handoff` 默认关闭。只在加载的内存副本中修正已确认的开场交接，原始文件保持不变。正常的游戏存档仍遵循播放器原有的读写规则。此开关适用于桌面播放器、命令行整帧截图和批量验收，网页版不自动启用。

| 版本 | 游戏码 | 字节数 | 整份镜像 CRC32 | 处理方式 |
|---|---|---:|---|---|
| 星之卡比 梦之泉 CGP | A7KJ | 8716032 | F1E1DAC9 | 在开场移交控制前关闭 IE，保留原入口 080000C4 |
| 索尼克战斗 熊组简体 | BSBJ | 16777216 | 4FF5B39D | 开场返回 080000CC，恢复栈和 IRQ 入口初始化 |
| 索尼克战斗 熊组繁体 | BSBJ | 16777216 | 1A5956B3 | 同上 |

游戏码、长度、CRC32 和原指令都要匹配。未命中时按原样运行。补丁在加载后、构建总线前应用，不改变通用 IRQ、Flash 或内存映射行为。

```powershell
cargo run --release --offline --locked --example play_rom -- --compat-handoff 样本.gba
cargo run --release --offline --locked --bin gba-cpu -- --frames 样本.gba 1000 预览.ppm --scanout 逐行.ppm --compat-handoff
python -X utf8 -B ../tools/batch_probe_gba.py D:/gba-roms-459 --jobs 16 --compare-scanout --compat-handoff --out "../target/gba-probe-$(Get-Date -Format yyyyMMdd-HHmmss)"
```

批量模式会将启用开关的结果单独放在输出目录的 `compat/` 下。报告列出实际命中数量和卡带名称。第 1000 帧通过和多帧复核恢复仍分列，比较默认成绩时请保持镜像、脚本和取图方式一致。

## 已实现的范围

- ARM 与 Thumb 指令覆盖算术、逻辑、移位、乘加、访存、块传输与跨模式调用，并处理 CPSR/SPSR 和各模式的独立寄存器。
- CPU 分别推进取指、访存和内部周期。CPU 内部运算可和 DMA 同拍推进，取指或访存时等待 DMA 交还总线。使用两级预取保存下一条和再下一条指令，并在跳转、模式切换和异常时从新地址重取。卡带访问区分顺序与非顺序等待，读取 `WAITCNT` 的配置并模拟八个半字的预取缓冲。
- 启动支持从地址 0 执行自备的 16 KiB BIOS，或初始化常用栈后直接运行卡带。已验证 SWI、未定义指令、IRQ 的向量进入与返回，以及 HALT 和按键唤醒 STOP。
- 视频：Mode 0–5 按扫描线生成画面。Mode 0–2 支持普通图块和仿射背景，Mode 3–5 支持位图变换，Mode 4、5 可切页。支持 4bpp 和 8bpp 精灵、1D 和 2D 图块编址、仿射和倍尺寸裁剪。支持背景和精灵马赛克、矩形窗口、精灵窗口、混色和亮度特效。
- 外设包括四个定时器、显示和定时器中断、四通道普通 DMA、DMA1/2 音频补给及 DMA3 显示同步传输。
- 音频支持 A/B 数字采样、两路方波、波表和噪声，以 32,768 Hz 输出立体声。桌面和网页均可播放。
- 存档支持 32 KiB SRAM、64/128 KiB Flash 和 512 B/8 KiB EEPROM。桌面和网页可读取和保存原始存档。
- 串口支持普通模式（8/32 位，内部时钟与外部时钟、完成中断）、多人模式（单进程内 2~4 个实例经共享链接总线互联，按主机→从机时隙轮转，握手与完成中断）、UART 模式（收发队列、四档波特率、7/8 位数据、收发状态位与 IRQ 使能、两实例点对点）、通用模式（4 位引脚按方向读写、SI 下降沿中断）和 JOY BUS 模式（从机寄存器 JOYCNT/JOY_RECV/JOY_TRANS/JOYSTAT、命令注入式协议状态机，支持 00h/15h/14h/FFh 帧与 W1C 中断）。真实链路时隙的数据交换已验证；UART 的 CTS/FIFO/奇偶与 JOY 的物理时序仅做寄存器语义，物理引脚的逐拍时序和 GameCube 主机往返留待实机对照。

后续阶段见 [整机开发路线](ROADMAP.md)。本原型已验证部分开源 GBA ROM，商业游戏兼容性仍待验证。

自制指令 ROM 可用 `cargo run --offline --locked -- --rom demo.gba 8 frame.ppm` 执行指定数量的指令，并输出 Mode 3 静态画面。输出文件需使用新路径。遇到未实现的指令会报告取指地址。

## 方向键方块演示

运行 `cargo run --offline --locked --example square`。点一下窗口获取焦点，用方向键移动红色方块，按 Esc 退出。

桌面窗口每次只传入按键状态并显示画面。自制 ARM 程序读取 `KEYINPUT`（地址 `0x04000130`），通过 `TST` 判断按键并决定新位置，再用 `STR` 擦掉旧方块、画出新方块。自动测试检查四个方向、松开按键和屏幕边界。每次窗口刷新对应一轮演示程序循环。普通卡带按硬件的扫描线事件推进整帧。

尚待完善的功能包括行内寄存器切换的取数边界、卡带访存边界、各型号 Flash 的实机计时，以及更多卡带的兼容性。位图模式下，映射到背景区域的部分精灵显存镜像读取为零，写入会被忽略。音频已按 DAC 量纲混音，SOUNDBIAS 偏置、10 位裁剪与 PWM 量化（9/8/7/6 位四档）均已实现，非默认档的采样周期仍固定为 32,768 Hz。

## 本地网页播放器

从本目录构建并启动，浏览器访问本机的 8766 端口。

```powershell
rustup target add wasm32-unknown-unknown
./tools/build_web.ps1 --offline
python -X utf8 -m http.server 8766 --bind 127.0.0.1 --directory web
```

选择本地 `.gba` 文件开始运行，按「开启声音」播放。可以通过键盘或屏幕按键操作。需要 BIOS 的卡带可先选择自备的 16 KiB BIOS，再载入卡带。网页在本机执行 ROM，存档按 ROM 内容隔离，刷新后重新选择同一份卡带即可恢复。可手动导出 `.sav`，导入有效存档后会重新启动当前卡带。

桌面版在 ROM 旁读取 `游戏.gba.sav`。关窗、按 Esc 或模拟器报告运行错误时，若存档有变化，会先写临时文件再替换旧存档。普通卡带按 ROM 内的存档库标识识别。缺少标识时默认不提供存档空间。Flash 模拟两种 Macronix 容量，字节编程和擦除期间可轮询 DQ7 忙碌状态。桌面版已接入画面、按键、存档和立体声播放（cpal 音频输出，无音频设备时静音运行）。

EEPROM 的 DMA3 读命令按 9 或 17 个半字结束，末位允许为 0 或 1。写命令仍要求末位为 0。下列镜像使用 SRAM 驱动却保留了 EEPROM 标识。只有游戏码、字节数和整份 ROM 的 CRC32 都匹配时才使用 32 KiB SRAM。

| 镜像 | 游戏码 | 字节数 | CRC32 |
|---|---|---:|---|
| 铁臂阿童木 | BTAJ | 8287751 | 33800522 |
| 超级方块战士 II | AZ8P | 8388608 | 88C4D436 |

旧存档容量不匹配时不自动转换。桌面版拒绝载入并提示容量错误，网页版保护原有浏览器存档。自制网页测试 ROM 和显存等待点测试 ROM 在测试内存中声明 SRAM，磁盘上的测试镜像保持原样。

安装 Playwright 及其 Chromium 后，可运行 `node tests/web_player.cjs`。测试使用自制 ROM 验证画面、按键、非静音采样、导出和刷新后恢复。

设备短时赶不上模拟速度时，播放器会先显示已完成的画面，再继续补帧。音频缓冲不足时会暂时降低播放速度，缓冲恢复后逐步回到原速。降速会降低音高。

## 独立汇编验证

使用 Keystone 0.9.2 汇编自制演示。测试程序从 ARM 切到 Thumb，调用函数，画出第一个红色像素和第二个蓝色像素。

```powershell
python -X utf8 tools/assemble_demo.py demo.gba
cargo run --offline --locked -- --rom demo.gba 24 frame.ppm
```

构建脚本需要可导入 Keystone。Rust 模拟器无需安装它即可运行 ROM。示例 ROM 由模拟器直接从卡带地址取指，用来验证核心执行路径。

## 第三方指令测试

使用 [jsmolka/gba-tests](https://github.com/jsmolka/gba-tests) 的 ARM 和 Thumb ROM 从卡带入口启动，两个结果页均显示 “All tests passed”。ROM 保存在构建目录，未纳入源码。该套件主要验证指令行为，整机游戏兼容性仍待验证。

```powershell
cargo run --release --offline --locked -- --rom target/jsmolka/arm.gba 204000 arm-result.ppm
cargo run --release --offline --locked -- --rom target/jsmolka/thumb.gba 204000 thumb-result.ppm
```

## CPU 时序和 BIOS 验收

从复位向量启动 mGBA 测试套件。回归采用双 BIOS（emibios 0.2.2 + Cult-of-GBA），各组使用表中指定的 BIOS，以实测通过数作为门槛。剩余差异见 [路线图](ROADMAP.md)。 [mGBA 测试套件](https://github.com/mgba-emu/suite)

| mGBA 分组 | BIOS | 基线分数 |
|---|---|---:|
| 内存 | emibios 0.2.2 | 1552/1552 |
| I/O 读取 | emibios 0.2.2 | 130/130 |
| 时序 | emibios 0.2.2 | 2020/2020 |
| 定时器计数 | Cult-of-GBA | 936/936 |
| 定时器 IRQ | Cult-of-GBA | 90/90 |
| 移位 | Cult-of-GBA | 140/140 |
| 进借位 | Cult-of-GBA | 93/93 |
| 长乘法 | Cult-of-GBA | 72/72 |
| BIOS 数学 | emibios 0.2.2 | 615/615 |
| DMA | Cult-of-GBA | 1244/1244 |
| 串口寄存器读写 | Cult-of-GBA、emibios 0.2.2 各自验证 | 90/90 |
| 串口时序 | Cult-of-GBA、emibios 0.2.2 各自验证 | 4/4 |
| 其他边界 | Cult-of-GBA | 12/12 |

四个定时器共用系统分频，启停不会重置分频相位。当前分别建模运行中的 IRQ 请求、HALT 唤醒与 IME 传播延迟。 [定时器硬件笔记](https://nba-emu.github.io/hw-docs/timers.html) · [IRQ 传播参考](https://github.com/nba-emu/NanoBoyAdvance/blob/master/src/nba/src/hw/irq/irq.cc)

读定时器低半字会得到当前计数，停止后会得到冻结的计数。写入低半字设置重载值，在下一次溢出或从停止切换到运行时生效。 [GBATEK 定时器寄存器](https://mgba-emu.github.io/gbatek/#gba-timers)

CPU 进入 IRQ 前会按总线状态计入最后一次取指的耗时。有可用的卡带预取时，这次取指也可以消耗预取数据。独立 IRQ 延迟 ROM 的片内工作内存、片外工作内存和卡带 ROM 三项分别测得 **92、112、120 拍**，均通过。 [IRQ 延迟测试 ROM](https://github.com/nba-emu/hw-test/tree/master/irq/irq-delay)

+ Cult-of-GBA 保存为 `target/cult-gba-bios.bin`，SHA-256 为 `61af6e8c2db6cf24aa6924e8133f6a50833158fca33ff08ea5e11e1a06e132f2`。 [Cult-of-GBA 源码](https://github.com/Cult-of-GBA/BIOS/tree/a30e9a96df083628b650724b7d4d7112b4070b98)
+ emibios 0.2.2 保存为 `target/emibios-0.2.2.bin`，SHA-256 为 `95e6c8a6c236ed8e2629bdb60bc75791434c4f08ca69ad2305e30ca3f3c29d1b`。 [emibios 0.2.2 发布页](https://github.com/coolbho3k/emibios/releases/tag/0.2.2)
+ [预编译测试 ROM](https://raw.githubusercontent.com/Asphaltian/sgba/main/Assets/roms/suite.gba) 保存为 `target/mgba-suite.gba`，本次运行的 SHA-256 为 `c8f9846058af9472c321000900ceb57e14fb42ca05d77b17eb7cbe8736c85512`。

```powershell
cargo test --release --offline --locked --test cpu_roms mgba_ -- --ignored --nocapture
cargo run --release --offline --locked --example play_rom -- game.gba bios.bin
```

桌面命令省略第二个文件时直接启动卡带。从复位到套件菜单已用开源替代 BIOS 验证，任天堂原版 BIOS 仍待使用自备副本验证。直接启动时，Rust 高层仿真（HLE）处理已实现的 SWI 服务，包括 Halt、Stop 和 VBlankIntrWait。

### 可选的内置 BIOS 试验入口

使用 Rust 接口时，先在已装入卡带的总线上调用 `bus.load_builtin_bios()?`，再用 `Cpu::from_reset()` 创建 CPU。桌面端和网页端的默认启动方式保持不变。再次成功加载外部 BIOS 会关闭内置分派。

该入口在内存中生成 16 KiB 的 ARM 镜像，经 `Bus::load_bios` 安装。复位、SWI 和 IRQ 通过镜像向量取指。只有内置镜像在 SVC 模式下执行到 0x100 的指定指令时才转入原有 Rust 服务。镜像不含零售 BIOS 内容，服务覆盖和时序仍受 HLE 限制。

`tests/builtin_bios.rs` 验证复位、ARM 和 Thumb 调用、中断、受保护读取、等待恢复、软复位和外部镜像隔离。备好 mGBA 套件后，可执行以下命令对照两条 HLE 路径。

```powershell
cargo test --release --offline --locked --test cpu_roms hle_ -- --ignored --nocapture
```

直接 HLE 和内置试验镜像各自要求上表 13 个分组全部满分，每条路径合计 6998/6998。外部 BIOS 单独验收。内置入口仍属试验功能，测试成绩仅说明这些用例通过。

#### 等待服务与串口

- `Halt`（SWI 02）在唤醒后计入服务返回和流水线重填。IME 关闭时也能唤醒。发生 IRQ 时扣除调用处已经多花的取指周期。`IntrWait` 和 `VBlankIntrWait`（SWI 04、05）按 Cult-of-GBA 的标志复查与返回路径计时，扣除 HLE 重做分派和访问总线的耗时。直接写 HALTCNT 和外部 BIOS 保持独立。
- 普通串口内部时钟启动后，首位在第 10 或 66 拍移出，之后每 8 或 64 拍移一位。普通 8 位传输保留发送寄存器高字节。32 位数据仅在对应模式可见。未接线时，多人接收槽读零。已接线时由链路提供各槽状态。
- JOYCNT 跨模式可访问。JOY 模式下，主机写入的数据经 JOY_RECV 读取，本地写 JOY_TRANS 后由主机命令取走，本地读取发送寄存器返回零。寄存器和命令测试未覆盖真实 GameCube 链路的物理时序。

#### 数学服务与执行周期

`ArcTan` 和 `ArcTan2` 使用完整的 32 位输入。乘法先取低 32 位再算术右移，保留角度以外的寄存器结果。平方根通过整数迭代计算，并返回最后一轮的平均值和商。BIOS 调用可能改变 r1、r3，后续指令如需原地址应使用独立寄存器。

除法、反序除法、平方根、反正切和快速复制按 emibios 0.2.2 在片内栈上的执行路径计时。服务号读取和返回取指沿用总线等待规则。除法按商位数和首次试减分支计时，平方根累计每轮代价，反正切复用 ARM 乘法耗时。套件中标作 `CpuSet` 的时序项实际调用 `CpuFastSet`（SWI 0x0C），按每组 8 个字计入循环开销，数据访存仍逐笔处理。

可用 `cargo test --offline --locked --test bios_math2` 验证数学边界和定时器读数。现有用例未覆盖全部 SWI 的周期、片外栈和服务途中插入中断的时刻。服务耗时变化可能使固定帧截图落在不同的动画阶段。

## 第三方 Pong 验收

从 [作者仓库](https://github.com/ZeroDayArcade/Pong-Homebrew-GBA) 下载 MIT 许可的 `Pong-Homebrew-GBA.gba`，保存为 `target/pong-homebrew.gba`。本次验收的 ROM SHA-256 是 `3c850319ddef6d237756dd64b85ddf3b75bf7c096feb2408ed1b2dd0a05a0158`。

```powershell
cargo run --release --offline --locked --example play_rom -- target/pong-homebrew.gba
cargo test --release --offline --locked --test pong -- --ignored --nocapture
```

桌面窗口按 Enter 开局，开球倒计时结束后用上下键移动球拍，Esc 退出。测试自动进入对局，比较无输入和上下按键三种情况下的球拍像素位置，并输出 `target/pong-verified.ppm`。

直启卡带以 BIOS 交接时的扫描线和受保护 BIOS 读锁存值开始。普通运行和 `IntrWait` / `VBlankIntrWait` 都先进入 ARM IRQ 向量，再读取 `[0x03007FFC]`；不以指针值筛选中断。客机负责应答 IF，并把已处理的位写到 `0x03007FF8`。等待期间 `r12` 指向 I/O 基址，服务返回时恢复调用者的 `r12`。

## Tonc 图块背景验收

从 [Tonc 作者的下载页](https://www.coranac.com/projects/#tonc) 获取 v1.4.2 的演示包，把其中的 `bin/sbb_reg.gba` 解压到 `target/bin/sbb_reg.gba`。验收用 ROM 的 SHA-256 为 `1b429f9b0a5b91245925b8ae568ae8e2f419a3f1d1a56d16eb7be245f35c88be`。

```powershell
cargo run --release --offline --locked --example play_rom -- target/bin/sbb_reg.gba
cargo test --release --offline --locked --test video tonc_sbb_reg -- --ignored --nocapture
```

初始画面显示红色地图块。按住左上方向后，视野绕过地图原点，能同时看到红、绿、蓝、灰四个地图块。测试通过卡带启动、注入按键，并检查扫描输出中的四种颜色。

## 仿射背景验收

```powershell
cargo test --release --offline --locked --test video
```

自制 ARM 卡带在 Mode 2 循环读取 R 肩键。按下时把背景旋转 90°，松开时恢复，测试比较同一屏幕坐标的颜色。另有像素测试验证 Mode 1 的普通背景与仿射背景叠放、缩放和边缘回绕，Mode 2 的双层优先级，以及帧中改写参考点。

从 Tonc v1.4.2 演示包将 [`bin/sbb_aff.gba`](https://gbadev.net/tonc/affbg.html) 解压到 `target/bin/sbb_aff.gba`。验收用 ROM 的 SHA-256 为 `13cf10496eedd894aec56d7b0eba3cc9403c6de598bfe9a1432874f5f9fe5e80`。

```powershell
cargo run --release --offline --locked --example play_rom -- target/bin/sbb_aff.gba
cargo test --release --offline --locked --test video tonc_sbb_aff -- --ignored --nocapture
```

桌面窗口按 S 对应 GBA 的 R 肩键，旋转背景。自动测试对比说明框上方的地图像素，确认无输入时画面稳定，按住 R 后地图发生变化。

## Tonc 矩形窗口验收

从同一个 v1.4.2 演示包将 `bin/win_demo.gba` 解压到 `target/bin/win_demo.gba`。验收用 ROM 的 SHA-256 为 `1bb86a5af8c0653c941047194d21598c34892e86e4e0c63b2c4ec64150376e1a`。

```powershell
cargo run --release --offline --locked --example play_rom -- target/bin/win_demo.gba
cargo test --release --offline --locked --test video tonc_win_demo -- --ignored --nocapture
```

方向键移动透视窗口。自动测试读取第 25 行的像素，验证按住右方向后透视窗口向右移动，且第 0 行保持原样。

## 精灵窗口验收

4bpp 或 8bpp 精灵标记为 OBJ Window 后，其非零像素形成遮罩，透明像素保留空洞，仿射精灵的遮罩会一起变换。窗口内使用 `WINOUT` 的高字节设置图层和特效。多个精灵窗口的形状合并，重叠时依次由 WIN1、WIN0 覆盖。

```powershell
cargo test --release --offline --locked --test video obj_window
```

## 亮度特效验收

`BLDCNT` 选择特效及目标图层，`BLDY` 设置提亮或压暗的强度，`BLDALPHA` 设置透明混合的两个权重。扫描线合成保留最上层和紧挨着的下一层像素，窗口和图层标志决定是否启用普通混色。支持半透明 4bpp 精灵与背景或底色混合。Mode 4 的调色板索引 0 作为透明像素参与图层合成。

```powershell
cargo test --release --offline --locked --test video brightness
```

### Tonc 透明混色验收

从 Tonc v1.4.2 演示包解压 `bin/bld_demo.gba` 到 `target/bin/bld_demo.gba`。验收用 ROM 的 SHA-256 为 `2990fbe308b5d5b28117eecf8721b36847e3d561ff08fe6e32bb1ee0eb5bc472`。

```powershell
cargo run --release --offline --locked --example play_rom -- target/bin/bld_demo.gba
cargo test --release --offline --locked --test video tonc_bld_demo -- --ignored --nocapture
```

桌面窗口按 S（R 肩键）进入混色模式，按左、上调整前后层权重。自动测试验证权重变化及精灵区域的像素变化。

## Mode 5、仿射精灵和马赛克验收

从 Tonc v1.4.2 演示包将 `bin/obj_aff.gba` 和 `bin/mos_demo.gba` 解压到 `target/bin/`。桌面窗口运行 `obj_aff` 后按 S 旋转精灵。运行 `mos_demo` 后按右方向调整精灵马赛克，按 Z 加右方向调整背景马赛克。

```powershell
cargo test --release --offline --locked --test video
cargo test --release --offline --locked --test video -- --ignored --nocapture
```

像素测试验证 Mode 5 的双页、160×128 的边界和位图旋转，8bpp 精灵的调色板和两种寻址方式，仿射精灵窗口的矩阵和裁剪，以及背景与精灵的马赛克取样。还验证了相邻像素绿色通道交换，以及 HBlank 设置降低单行精灵取样预算时的裁剪。

### 逐行输出回归基线

`tests/ppu_latch_baseline.rs` 内置六个自制 ARM 小程序，分别启用 Mode 0–5。测试准备图案和地图，在帧间改变滚动、仿射参考点或显示页。以 `b149c91` 为基线，逐帧校验各模式前三帧 `scanout_rgb()` 全部 RGB 字节的 FNV-1a 64 位哈希。无需外部卡带。出现差异时先核对报错中的模式和帧号，查明变化原因后再决定是否更新基线。

```powershell
cargo test --release --offline --locked --test ppu_latch_baseline
cargo test --release --offline --locked --test video mode0_
```

### 扫描线内分段取样

写 Mode 0–5 背景显存前，模拟器先处理截至当前拍的图块读取。写显示寄存器、调色板、其余显存或 OAM 前，还会以每 4 拍一个像素结算当前行已经画完的部分。可见的 240 个像素画完后，整行在第 1006 拍进入 HBlank 时发布，并在发布后请求 HBlank DMA。测试覆盖行中改亮度、调色板、滚动和显存，以及 DMA 改下一行的滚动。

测试覆盖第 7、8 拍改滚动或调色板，第 39、40 拍切换背景启用位，以及第 1005、1006 拍收行和发起 DMA。第 40 拍写入已经错过本次显示控制采样，画面比第 39 拍写入晚一行改变。这里验证的是现有三段锁存和分段合成模型。

### 背景显存争用

Mode 0 的 BG0–BG3 分用四拍中的不同位置。8 像素的图块先读编号，再按色深读取 2 个或 4 个半字的数据。横向滚动的低 3 位改变读取的相位。第 1004–1006 拍可以读图块编号，此前开始的图块数据读取可以延续到 HBlank。显存争用和逐行输出共用取数相位。 [NanoBoyAdvance 图块取数参考](https://github.com/nba-emu/NanoBoyAdvance/blob/master/src/nba/src/hw/ppu/background.inl#L3-L119)

Mode 0–1 的普通图块层在相关写入前和收行时，分背景推进尚未处理的取数时隙。读取地图项后保留图块行地址、翻转方向、色深和调色板组。每次读取图案半字，保存 4 个 4bpp 或 2 个 8bpp 索引，透明索引也保留。合成时再查调色板。换行才清空缓冲，避免第 1006 拍的写入污染下一行。

例如 BG0 水平滚动为 0 时，第 32 拍读取第一项地图，第 36 拍读取图案首个半字。第 32 拍结束后改地图不改变本次选中的图块，第 35 拍结束后写图案仍能改变首个半字。测试覆盖四层时隙、低位滚动、两种色深、翻转、连续改写和换行。即时预览仍读取当前显存。分段合成中尚未取到的列沿用即时取样，行内切换模式、改变滚动或色深时的精确边界仍待真机对照。

Mode 1 的 BG0、BG1 沿用普通图块的取数位置，仿射 BG2 从第 34 拍起占用每四拍的后两拍。CPU 和 DMA 等到任一背景都不用显存的时刻再访问。普通背景可以在行消隐中读完已经开始的图块，仿射 BG2 在行消隐开始时释放总线。

Mode 2 从每行第 32 拍开始，四拍一组，BG3 读取前两拍，BG2 读取后两拍。两个背景同时开启时，CPU 或 DMA 与它们争用背景显存会等到第 1006 拍进入 HBlank。Mode 3–5 的 BG2 从第 35 拍起每四拍读取一次。32 位访问为两个半字分别找空位。强制空白、VBlank 及精灵显存区跳过背景等待。仿射取样地址变化和双半字写入分别生效的时刻仍待细化。 [NanoBoyAdvance 背景取数参考](https://github.com/nba-emu/NanoBoyAdvance/blob/master/src/nba/src/hw/ppu/background.cc#L79-L104)

Mode 1–2 的仿射层按列取样。BG2 在第 `34 + 4x` 拍读地图项，BG3 在第 `32 + 4x` 拍读地图项，各自在下一拍读取图案索引。跨拍改写地图不会改变已选定的图案地址。Mode 3–5 在第 `35 + 4x` 拍取位图，Mode 4 保留索引，Mode 3 和 5 保留直接色。第 34 拍后写入会影响第一列，第 35 拍后写入只影响后续列。调色板、窗口、混合与绿色交换仍由合成阶段处理。

Mode 1 另有自制等待点测试，BG0 使用 4bpp，BG1 使用 8bpp 且横向滚动 5 个像素，BG2 使用仿射图块。测试独立列出时隙，检查 CPU 和 DMA 各 1231 个写入位置。公开测试 ROM 的背景菜单不包含 Mode 1，仍待真机对照。

```powershell
cargo test --release --offline --locked --test video mode1_cpu_and_dma
```

从 [公开测试项目](https://github.com/nba-emu/hw-test/tree/master/ppu/ram-access-timing) 下载 `ram-access-timing.gba`，保存为 `target/ppu-ram-access-timing.gba`。验收文件的 SHA-256 为 `b7a7b370721c771c6ccf9e1a338b475e1881890f37d5c9a672bc67e92b89de12`。

```powershell
cargo test --release --offline --locked --test cpu_roms hardware_rom_measures -- --include-ignored --nocapture
```

## DMA 总线时序

从 SRAM 读取时，DMA1–3 将对齐地址处的单字节重复填满半字或整字。DMA3 写 SRAM 时只写入对齐地址处的最低字节。普通存档区 0x0E 与 0x0F 镜像使用相同规则。

立即、HBlank 和 VBlank 请求进入同一队列。启动后，每个 16 位或 32 位传输单位分别计入读取和写入耗时，卡带访问使用 `WAITCNT`。多个通道就绪时，编号最小的优先，下一个传输单位可以换通道。最后一次写入后，DMA 走完收尾周期，再清除非重复传输的启用位并按设置请求 IRQ。HBlank 重复传输可重载目标地址。

DMA 占用总线时，CPU 等到总线可用才继续，显示、定时器和音频时钟仍推进。纯内存 DMA 期间，空闲的卡带总线继续填充指令预取。DMA 读取或写入卡带时清空预取。交回总线后，CPU 可以消费已预取的指令。若首笔取指需要直接访问卡带，则使用非顺序等待。预取即将完成时是否需要额外等待，仍待逐拍验证。宿主可以用 `Bus::advance` 推进指定的硬件周期，再读取 DMA 传输结果。

### 精灵、调色板与显示控制时序

精灵引擎从每行第 40 拍开始准备下一条可见扫描线，按两拍一个时隙读取 OAM 属性、仿射矩阵和精灵瓦片。CPU 和 DMA 分别等待 OAM 或精灵显存释放。打开 HBlank 空闲位会缩短精灵的取数窗口。强制空白时，精灵引擎仍由当前精灵启用位控制。 [NanoBoyAdvance 精灵取数参考](https://github.com/nba-emu/NanoBoyAdvance/blob/master/src/nba/src/hw/ppu/sprite.cc)

调色板按画面合成需求抢占总线。底色和索引色占用主颜色时隙，透明混色才按需读取第二个颜色。Mode 3 和 Mode 5 的 RGB555 像素可以直接使用显存中的颜色。 [NanoBoyAdvance 画面合成参考](https://github.com/nba-emu/NanoBoyAdvance/blob/master/src/nba/src/hw/ppu/merge.cc)

逐行输出按取数时刻保留精灵属性、仿射矩阵、像素索引和精灵窗口覆盖范围。以第一个可见精灵为例，普通精灵在第 40、42 拍读完属性，第 44 拍读取首对像素。仿射精灵从第 44 拍起读取矩阵，第 54 拍读取首个像素。调色板在合成时查询。奇偶行分别保存，取数跨行时互不覆盖。即时预览和首帧缺少预取的行仍按当前内存取样。

显示控制寄存器每行第 40 拍采样。背景启用和退出强制空白要等采样值经过三段锁存，关闭背景或开启强制空白立即生效。实时输出会在锁存改变时结算已完成的画面。调色板占用仍有部分依靠分段渲染的取样结果，寄存器在取数途中改写的极端情况待进一步对照真机。 [NanoBoyAdvance 锁存参考](https://github.com/nba-emu/NanoBoyAdvance/blob/master/src/nba/src/hw/ppu/ppu.cc#L234-L237)

## 已知启动问题与复核记录

开启 `--compat-handoff` 后第 1000 帧有 453/459 款通过，补采后为 458/459。历史问题按镜像版本记录，结果不代表可以通关。

| 样本 | 原因及处理 | 记录 |
|---|---|---|
| 上海 | EEPROM 读指令末位未初始化，按 DMA 长度终止读取 | `5eb9e22` |
| 铁臂阿童木、超级方块战士 II | 汉化版实际使用 SRAM，按镜像指纹覆盖残留的 EEPROM 标签 | `5eb9e22` |
| 鬼太郎、拳皇 EX、小青蛙、钢铁帝国、龙战士 | 第 1000 帧为单色，多次补采后确认出画 | `5eb9e22` |
| 卡比梦之泉、索尼克战斗简繁版 | 汉化开场交接异常，须显式启用内存补丁 | `5eb9e22` |
| F-Zero、机战 D | 分别为特定损坏包及空占位文件，恢复后校验或忽略空项 | `5eb9e22` |
| 魔戒奇兵 | Vast Fame 越界读取图案和 SRAM 重排 | `b9c2f87` |
| 蓝宝石早期错译版 | 只剩 1 MiB，第 0 帧访问 0x081B123C 越界。补入 Metore 版剩余字节后完全等同该版，缺原译本证据，保留失败 | 第 75 项 |
