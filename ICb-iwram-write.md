# IC-b · IWRAM 写入者追溯

**写入者仍待实测。** 两帧快照给出了最终字节，无法恢复两帧之间的总线事务。两个寄存器在故障时均为全一，也无法确定写入时哪条指令使用了哪个寄存器。本次只使用合成指令和数据验证了追溯路径。

## 独立译码

按 ARM DDI 0210C 图 1-5，先看完整的格式选择位。对 `0xE19F07FF`，条件码为 AL，位 27–25 为 000，位 7、4 同时为 1，位 6–5 为 11。它匹配半字及有符号传输的大类。P/U/bit22/W/L 依次为 1/1/0/0/1，表示预索引、加偏移、寄存器偏移、无写回、读。Rn=15、Rd=0、Rm=15。候选形式是 `LDRSH r0, [pc, +pc]`，但寄存器偏移格式要求位 11–8 为零，实际为 7，而且偏移寄存器不能使用 PC。该字没有合法的 ARMv4T 助记符。当前 `step_arm` 在半字传输分支同时命中这两项拒绝条件。[ARM7TDMI TRM 图 1-5](https://documentation-service.arm.com/static/5f4786a179ff4c392c0ff819#page=32)

任务书对位 24–21 的数值 12 取值正确，但只有选中数据处理格式后这四位才表示 ORR。数据处理的 I=1 才表示立即数，实际 I=0。真正表示所列立即数 ORRS 的编码为 `0xE39F07FF`。故障的十进制到十六进制换算正确。

## 读取写入历史

普通构建默认关闭；诊断程序编译时加 `--features iwram-write-log`。单元测试通过 `cfg(test)` 使用同一实现。Bus 字段、CPU 上下文设置、DMA 标记和内存写入探针均由条件编译控制，因此默认产品构建没有新增的日志存储、分配或热路径判断。启用 feature 的构建仍需显式指定窗口才开始记录。

```rust
bus.enable_write_log(lo, hi); // 规范 IWRAM 字节地址，两端都包含
let result = cpu.run_frame(&mut bus);
for r in bus.write_log() {
    eprintln!("{r:?} {:?}", r.store_mnemonic());
}
result?;
```

镜像写入按物理 IWRAM 偏移匹配窗口；记录保留实际总线地址。只要写入覆盖窗口中的任一字节，就保留整笔地址、宽度（字节）和小端数值。CPU 记录取自已发射的流水线 opcode，保留 ARM/Thumb 状态和指令 PC；可区分 STR、STRH、STRB、多寄存器存储和交换。DMA 在实际目标写周期标记通道，并在完成后恢复原上下文。DMA 的 PC 仅表示当时 CPU step 的 PC，独立推进总线时为 None。无 BIOS 的 SWI 拷贝、解压和清零记录服务号，批量清零按模拟的字节变化展开。加载真实 BIOS 时记录实际执行写入的 BIOS 指令。宿主直接写 Bus 单独标为 Host。

沿用工作树现有 CPU trace 的固定双倍数组与回绕时压紧策略。`write_log() -> &[WriteRecord]` 始终按从旧到新返回最近 64 笔。重新 enable 开始新历史，clear_write_log 清空并继续监听，disable_write_log 释放记录器。逐字节查找最后一条覆盖记录能识别部分覆盖；若已覆盖 64 笔历史，可缩小窗口或更频繁地读取。

## Undefined 异常与回归风险

1. **当前停止策略。** 无 BIOS 时保留 `Unsupported(word)` 便于暴露损坏的取指及模拟器实现缺口。`0xFFFFFFFF` 首先命中 `cond == 15`。ARMv4 对条件码 1111 规定为 UNPREDICTABLE，无法推出它一定进入 Undefined 向量，也不能保证跳过。对架构确实要求陷入的指令，应把客体异常与尚未实现的合法指令分开判定。[ARM Architecture Reference Manual，Condition field](https://documentation-service.arm.com/static/5f8dacc8f86e16515cdb865a#page=112)
2. **417 款的风险。** 目前有 BIOS 时，step_inner 已把 ARM/Thumb 返回的 Unsupported 统一转到 UND。无 BIOS 时改成一律跳转，会改变故障时的 PC、模式、LR、SPSR 和后续取指，且会把未实现的 BIOS 服务等宿主限制也当成客体异常。走不到有关分支的执行路径不受该改动影响；现有通过数不能证明每款游戏在所有场景都避开它。本次未做游戏回归或更改这一策略。
3. **向量与入口。** UND 模式为 0x1B，向量在低地址 0x00000004，属于 GBA 的 BIOS 区。enter_exception 能保存 CPSR、切换寄存器组、写 LR、屏蔽 IRQ、进入 ARM 状态并返回向量；调用方传入当前指令地址加宽度作为返回地址，再重填流水线。无 BIOS 时 read_bytes 在这一区域取不到指令，向量也没有映射到卡带或 IWRAM 的替代处理程序。强行进入只会在向量取指处遇到 Unmapped，不能靠这一个入口实现无 BIOS 的异常处理。[ARM7TDMI TRM §2.8](https://documentation-service.arm.com/static/5f4786a179ff4c392c0ff819#page=56) · [GBATEK，GBA Memory Map](https://mgba-emu.github.io/gbatek/#gbamemorymap)

## 快照中还可校正的推断

- 两组非全一的转变都恰好等于整个 32 位字减去 `0x00010001`，高低半字各减一也产生同一结果。一次写回预先算好的字即可得到每个终值。相邻两字变全一需要覆盖八个字节，一条 STM 或一次多单元 DMA 都可能覆盖它们。
- 若将表中的循环分支放回其 IWRAM 执行位置，`EAFFFFA9` 的有符号 imm24 为 −87。目标为指令地址加 8 再减 348，得到 `0x03000260`。按表首行计算，IWRAM 地址与 ROM 文件偏移的差为 `0x02F26458`。这两项算术均与写入者归属独立。
- ROM 搜索结果只约束原文件中是否有该连续字节串。它与 IWRAM 发生变化的观察相容，无法据此选定写入机制。

## 改动与验收

在 master 的 590e35c 工作树上扩展 Bus、CPU step 与 DMA 写入点。保留原有未提交指令 trace 和测试，仅增加诊断 feature 与四个纯 Rust 单测。覆盖三种普通 CPU 存储、镜像和窗口边缘、多次环绕、清空、关闭、SWI 拷贝及 DMA 实际写回。译码和异常策略保持原行为。

- `cargo test --offline --manifest-path gba-cpu/Cargo.toml`：202 通过，0 失败，18 忽略。相对题给基线多出的 10 项包括工作树原有的 6 个 trace 测试和本次的 4 个测试。
- `cargo build --release --offline --manifest-path gba-cpu/Cargo.toml` 通过；追加 `--features iwram-write-log` 的 release 构建也通过。
