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
| `0x0400_0120` | SIODATA32 低 16 位 | 32 位模式数据低半字 |
| `0x0400_0122` | SIODATA32 高 16 位 | 32 位模式数据高半字 |
| `0x0400_0128` | SIOCNT | 控制寄存器（普通模式）|
| `0x0400_012A` | SIODATA8 | 8 位数据寄存器 |
| `0x0400_0134` | RCNT | 多人模式控制 |
| `0x0400_0128` | SIOMULTI0 | 多人模式主机数据（复用地址）|
| `0x0400_012A` | SIOMULTI1 | 多人模式从机1数据 |
| `0x0400_012C` | SIOMULTI2 | 多人模式从机2数据 |
| `0x0400_012E` | SIOMULTI3 | 多人模式从机3数据 |

> **注意**：多人模式下 `0x0400_0120..0x0400_012E` 这四个半字分别映射到「主机/从机1/从机2/从机3」的数据槽，与普通模式的 SIODATA32 是**同一组地址、不同语义**。这是多人模式与普通模式最大的分歧点，实现时要按 RCNT 的 bit14（`0x4000`）区分模式。

---

## 三、多人模式协议要点（GBATEK，实现前联网核对）

1. **RCNT（`0x0400_0134`）**：
   - bit0–3 = 是否已连接（bit0=主机，bit1=从机1，bit2=从机2，bit3=从机3）
   - bit4–5 = 主机 ID / 本机 ID
   - bit6 = 传输错误标志
   - bit7 = 使能位（`0x80`，开始/复位传输）
   - bit14 = `0x4000`，多人模式选择（置位 = 多人，清零 = 普通）
   - bit15 = 波特率（0=9600，1=38400；多人模式常用 9600）
   - 写 RCNT 的 bit7 会启动一轮 16 拍的手握（handshake），各机轮询确认自己在总线上的位置。

2. **SIOCNT（多人模式下重定义）**：
   - bit0 = 波特率（0=9600，1=38400）
   - bit1 = SI 端子（SD 数据线方向）
   - bit2 = SI 电平
   - bit3 = 起始位（start bit）
   - bit4–5 = 数据长度（00=8bit，01=32bit，10=未用，11=未用）
   - bit7 = 使能位（开始发送）
   - bit8 = 发送中断使能
   - bit11 = 发送标志
   - bit12 = 接收标志 / SI 中断
   - bit14 = SI 中断使能（IRQ7）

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

### 步骤 2：实现 RCNT 寄存器（多人模式开关）

- `Hardware` 增加 `rcnt: u16` 字段；`read()`/`write()` 增加 `0x0400_0134` 分支。
- 写 RCNT bit7 时启动握手状态机；bit14 决定 `sio_*` 寄存器走普通还是多人语义。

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

1. **地址复用是最大的坑**：`0x0400_0120..012E` 在普通模式是 SIODATA32（2 个半字），在多人模式是 4 个数据槽。实现时**必须按 RCNT bit14 分流**，否则会污染已通过的普通模式测试（`tests/sio.rs` 现有 5 项）。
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
