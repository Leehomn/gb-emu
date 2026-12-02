# SIO 多人模式（Multi-Player）实现规划

> 自包含任务拆解。换模型/换平台后，把本文整篇贴给执行 Agent 即可开工。
> 本文只描述「单机内模拟 2~4 台 GBA 互联」的最小可用路径，不要求真机级逐拍精度（真机逐拍留到阶段 6 实机对照）。

---

## 一、目标与验收标准

在**同一个 Rust 进程内**模拟 2~4 台 GBA 通过 SIO 多人模式互联，使 NBA（NanoBoyAdvance）的 `multiboot` / `serial` 系列公开测试 ROM 能自动判分通过。

**验收（按优先级）：**

1. `cargo test --offline --locked` 全绿（现有 127 通过 + 18 忽略 + 本次新增）。
2. 新增单元测试能复现：主机发 32 字节、从机在轮到自己时隙收到对应字节，4 台轮转一圈数据正确。
3. 若 ROM 就绪：NBA `serial` / `multiboot` ROM 至少跑通一轮 handshake（能自动判分则记录分数）。

---

## 二、现状（已核实，勿重复探索）

**普通模式已实现**（commit `a859a12`），关键字段在 `src/hardware.rs`：

```rust
// Hardware 结构体（约 L230）
sio_data: u32,      // 32 位数据寄存器（0x0400_0120 / 0x0400_0122）
sio_byte: u8,       // 8 位数据寄存器（0x0400_012A）
sio_control: u16,   // SIOCNT（0x0400_0128）
sio_bits_left: u8,  // 剩余待移位的位数
sio_divider: u8,    // 当前位的分频倒计时
```

- 读分支 `read()` L349–363；写分支 `write()` L453–456；`write_sio_control` L529；`tick_sio` L541（每拍 `tick()` L569 调用）。
- **普通模式是单机自回环**：`tick_sio` 里 `sio_data.rotate_left(1)` / `sio_byte.rotate_left(1)` 模拟「SO 输出回灌 SI 输入」。多人模式要把这个回环替换成「跨实例的数据交换」。
- `Hardware::advance(cycles)` L717 是每拍推进点，`tick_hardware` L735 → `hw.tick()`。
- `Bus`（`src/lib.rs`）持有 `pub(crate) hw: hardware::Hardware`（L141，`hw: hardware::Hardware::default()` L181）。多人模式需要「多个 Bus 实例 + 一个共享的链接层」。

**寄存器地址（GBATEK，勿再猜）：**

| 地址 | 名称 | 说明 |
|---|---|---|
| `0x0400_0120` | SIOMULTI0 | 多人主机数据槽；普通模式为 SIODATA32 低半字 |
| `0x0400_0122` | SIOMULTI1 | 多人从机 1 数据槽；普通模式为 SIODATA32 高半字 |
| `0x0400_0124` | SIOMULTI2 | 多人从机 2 数据槽 |
| `0x0400_0126` | SIOMULTI3 | 多人从机 3 数据槽 |
| `0x0400_0128` | SIOCNT | 控制寄存器 |
| `0x0400_012A` | SIOMLT_SEND | 多人本机发送；普通模式为 SIODATA8 |
| `0x0400_0134` | RCNT | 模式选择 / 通用 I/O |

> 当 `RCNT.15=0` 且 `SIOCNT[13:12]=10` 时，四个连续半字映射为多人数据槽。

---

## 三、多人模式协议要点（GBATEK，实现前联网核对）

1. **RCNT（`0x0400_0134`）与模式选择**
   - `RCNT.15=0` 时，`SIOCNT[13:12]` 的二进制值 00、01、10、11 依次选择 Normal 8bit、Normal 32bit、Multiplay 16bit、UART。RCNT.14 不参与这四种模式的选择。
   - `RCNT.15=1` 时，RCNT.14 为 0 选择 General Purpose，为 1 选择 JOY BUS。本模拟仅保留模式位供读回。
   - bit0–3 依次为 SC、SD、SI、SO 当前引脚电平。SIO 模式下只读，只有 General Purpose 模式可写。本阶段均读 0。
   - bit4–8 未使用，应写 0，可读写并保留写值。
   - bit9–13 未使用，只读，恒为 0。
   - bit14 在 SIO 模式下未使用，应写 0，可读写并保留写值。
   - bit15 可读写并保留写值，Normal、Multiplay 和 UART 模式要求此位为 0。

2. **SIOCNT（多人模式）**
   - bit0–1 为波特率，值 0、1、2、3 分别对应 9600、38400、57600、115200 bps。
   - bit2 为 SI-Terminal，只读，0 表示主机，1 表示从机。
   - bit3 为 SD-Terminal，只读，0 表示连接不良，1 表示全部就绪。
   - bit4–5 为多人 ID，只读，0 为主机，1–3 为从机。
   - bit6 为多人错误标志，只读。
   - bit7 为启动/忙位，0 表示空闲，主机写 1 启动传输，读到 1 表示忙。从机只读。
   - bit8–11 未使用，可读写，应写 0。
   - bit12 必须为 0，bit13 必须为 1。
   - bit14 为传输完成 IRQ 使能位。
   - bit15 未使用，只读，恒为 0。

3. **传输时序（多人模式核心）**：
   - 主机驱动 SCK 时钟，4 台机在同一总线上按「主机 → 从机1 → 从机2 → 从机3」的时隙轮流收发。
   - 每轮：主机先发 32 位（或 8 位），从机1 接着，依次到从机3，然后主机又接下一笔。
   - 数据线 SD 是双向共享，SCK 由主机提供，所有从机同步到主机的时钟。
   - 完成时各机在自己的 SIOCNT bit12 置「接收完成」，若使能则触发 IRQ7。

4. **单机内模拟的简化策略**：
   - 因为都在同一进程，可以用一个 `LinkBus`（链接总线）结构，让多个 `Hardware` 实例共享一个 `Rc<RefCell<LinkState>>`。
   - `LinkState` 持有：参与者的 ID 列表、当前轮次指针、每条数据线（SD/SCK）的当前电平、传输进度。
   - 主机的 `tick_sio` 负责推进时钟；从机在各自时隙响应。**不追求真机级 bit 精确，只求「数据在正确的时隙到达正确的机器」**——这是能过 NBA 测试 ROM 的最小要求。

---

## 四、实现步骤（边界清晰的子任务）

### 步骤 1：抽离链接层接口（重构，不动行为）

- 在 `Hardware` 里把「回环」抽象成可替换的 `sio_peer` 接口（trait 或函数指针）：
  - 普通模式（无 peer）：保持现有 `rotate_left` 自回环。
  - 多人模式（有 peer）：`tick_sio` 里改为从 peer 读 `SI` 输入、写 `SO` 输出。
- 目的：让单机回环和多机交换共用同一套 `tick_sio` 推进逻辑，避免复制粘贴。

### 步骤 2：实现 RCNT 寄存器

- `Hardware` 增加 `rcnt: u16` 字段；`read()`/`write()` 增加 `0x0400_0134` 分支。
- 读写掩码为 `0xC1F0`。本步骤仅保存 RCNT 可写位，模式分流与传输留待后续步骤。

### 步骤 3：实现 LinkState（链接总线）

- 新增 `src/link.rs`（或并入 `hardware.rs`）：
  ```rust
  pub struct LinkState {
      pub connected: u8,   // bit0-3 哪些机已连接
      pub master: u8,      // 主机 ID（0-3）
      pub data_slots: [u32; 4],  // 4 个数据槽（SIOMULTI0..3）
      pub phase: LinkPhase,      // Idle / Handshake / Transfer
      pub slot_index: u8,        // 当前轮到哪台机
      pub bit_index: u8,         // 当前位
  }
  ```
- 提供 `link_tick()`：主机推进时钟，从机在 `slot_index` 时隙读写 `data_slots`。

### 步骤 4：多 Bus 实例装配

- 提供一种「把 N 个 `Bus` 的 `Hardware` 接到同一个 `LinkState`」的方式（如 `LinkCable::connect(&mut [&mut Bus])` 或构造时注入 `Rc<RefCell<LinkState>>`）。
- 这样测试里可以建 4 个 `Bus`，连上同一根线，各自跑帧，数据按协议交换。

### 步骤 5：传输状态机与 IRQ

- 完成时各机在自己的 SIOCNT bit12 置位，按 bit14 触发 IRQ7（复用现有 `flags |= 1 << 7`）。
- 主机在最后一笔完成后清 RCNT bit7（传输结束）。

### 步骤 6：测试

- `tests/sio_multi.rs`：
  1. RCNT 读写掩码（bit14 模式切换、bit7 启动、bit0-3 连接状态）。
  2. 4 机互联：主机发 `0xAABBCCDD`，从机 1/2/3 在各自时隙收到，轮转一圈数据正确。
  3. 8bit 与 32bit 两种长度。
  4. 传输完成中断 IRQ7 在 4 台机上都触发。
  5. 回归：全量 `cargo test --offline --locked` 全绿。

### 步骤 7（可选）：NBA ROM 验收

- 若 ROM 就绪（`multiboot` / `serial`），跑一轮握手，记录分数。ROM 未就绪则跳过，如实标注「待 ROM」。

---

## 五、风险与注意事项

1. **地址复用**：按 `RCNT.15=0` 且 `SIOCNT[13:12]=10` 分流到多人模式。RCNT.14 不参与 SIO 分流。普通模式的 SIODATA32 占用前两个半字，SIODATA8 与多人发送寄存器共用地址。
2. **不要碰 `src/rtc.rs`** 和 `lib.rs` 里 `0x0800` 卡带区（RTC 已独立实现）。
3. **不要动 ROADMAP.md / README.md**（文档同步由主控另做）。
4. 多人模式的**真机逐拍时序**（SCK 抖动、起始位电平、握手 16 拍的精确间隔）极难，本文只要求「数据时隙正确」，不要求逐拍精确——这点要写进 commit 和文档，避免过度承诺。
5. 若发现「单机内多 Bus 模拟」与 NBA ROM 期望的「真机物理时序」差距过大导致判分失败，**停下来汇报**，不要硬改时序去凑 ROM（那是本末倒置）。

---

## 六、给执行 Agent 的约束

- 用 `cargo test --offline --locked`（在 `gba-cpu` 目录）验证，全绿才提交。
- commit message 中文，风格对齐历史（如「实现 SIO 多人模式单机多机互联与时隙传输」）。
- 每个子步骤一个 commit（或逻辑上合并），方便回滚。
- 完成后中文汇报：改了哪些文件、LinkState 设计、RCNT 位语义、传输状态机、测试数字、以及「真机逐拍」未覆盖的边界。
