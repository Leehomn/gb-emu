# KC · GBA CPU 崩溃现场 trace

## 读取现场

在需要诊断的 CPU 上调用 `enable_trace()`。当 `step` 返回错误时，`last_trace().last()` 对应该次调用，往前最多还有 63 步。重复开启会保留历史。

```rust
pub fn enable_trace(&mut self)
pub fn last_trace(&self) -> &[TraceEntry]
```

`gba_cpu::TraceEntry` 的公开字段为 `pc: u32`、`width: u8`、`instruction: Option<u32>`、`cpsr: u32`、`lr: u32`、`sp: u32` 和 `fault: Option<Fault>`。寄存器取自步进入时，错误取自步返回时。宽度以字节计，Thumb 半字零扩展。指令取自现有流水线，诊断过程不会额外读总线。

## 设计与语义

CPU 持有 `Option<Box<Trace>>`，默认关闭。运行时开关让同一个默认构建可以选择要诊断的 CPU。关闭时每步判断一次，直接进入原执行路径。两条路径共用内联执行函数，关闭路径传入常量 None，使 release 编译器可以消除指令采集。

逻辑容量固定为 64。为让跨环尾的历史仍能借作单个正序切片，分配 128 个物理槽，顺序追加。写满后把最新 64 条搬到前半区，再继续追加；每 64 次追加最多搬一次。`last_trace` 直接借用末尾窗口，读取无分配、无复制。

有两处诊断语义需要澄清：

- `Fault::Unsupported(word)` 携带指令值，故障 PC 要从 CPU 或 trace 获取。`Fault::Unmapped(addr)` 携带地址；数据访存错误时，该地址可以与执行 PC 不同。Fault 变体签名保持兼容。
- 一次 `step` 也可能处理 IRQ、DMA 等待或休眠，或者取指失败。这些步仍各占一条，`instruction == None`，宽度由进入时的 T 位决定。BIOS 接管的未定义指令以该步实际返回结果记录。

## 性能实测

Windows，Intel Core i7-14650HX，rustc 1.100.0，Cargo release 离线构建。基线链接改动前 master `590e35c` 的库。三种配置各测 21 轮，每轮轮换启动次序，取各组中位数。每个进程预热 10,000 步，再计时 500,000 步；分配、启动、输出均在计时区外。

| 配置 | 中位耗时 | 相对原版 |
|---|---:|---:|
| 原版 | 143.3584 ms | 基线 |
| 新版关闭 | 143.2877 ms | −0.05% |
| 新版开启 | 146.8009 ms | +2.40% |

开启相对新版关闭为 +2.45%。两项均满足本循环的阈值，关闭时的微小负差处于测量噪声量级。负载含块访存、寄存器操作和分支，百分比仅代表此负载。

复现负载使用 `Bus::new(&[0xe8a000fe, 0xe8b10f80, 0xe1a00002, 0xe1a01002, 0xeafffffa])` 和 `Cpu::new()`。将 r0、r1、r2 初始化为 RAM_START，在开启组调用 enable_trace，再按上述次数循环执行 `cpu.step(&mut bus).unwrap()`，结束时对 cpu 调用 black_box。

## 新增测试

`gba-cpu/tests/trace.rs` 的六项测试均通过：

1. 默认关闭时，成功和故障步均无历史，之后开启从空窗口开始。
2. ARM 切换 Thumb 时，核对步前 PC、宽度、实际指令、CPSR、LR、SP，以及重复开启的行为。
3. 连走 220 步，在每一步检查整个窗口的长度和 PC 顺序。
4. 两个 CPU 执行同一序列，逐步比较结果和全部通用寄存器，核对 Unsupported 现场及前序记录。
5. 同一故障重试 70 次，跳过故障指令后继续 140 步，窗口正常滚动。
6. 无法取指时保留步宽和 Unmapped 地址，指令字段为空。

完整离线测试合计 198 通过 / 0 失败 / 18 忽略。release 离线构建通过。
