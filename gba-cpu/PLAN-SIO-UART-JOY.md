# SIO UART / General-Purpose / JOY BUS 模式

> 阶段 5 串口联机收尾。前序：普通模式（8/32bit）、多人模式（4 机轮转）已实现，
> 见 `PLAN-SIO-MULTIPLAYER.md`。本文按 GBATEK（[Serial Communication (2)](https://mgba-emu.github.io/gbatek/#siocommunicationports)）
> 规划剩余三种模式的落地。物理逐拍时序（RS232 电平、SCK 抖动、JOY 起始位）不做，
> 目标是寄存器语义 + 可测试的数据回路。

## 现状

- `gba-cpu/src/hardware.rs`：`rcnt:u16`（读写掩码 `0xC1F0`）、`sio_control:u16`（普通/多人掩码 `0x7F8B`）、
  `sio_data:u32`、`sio_byte:u8`、`sio_bits_left`、`sio_divider`、`sio_peer:Option<Box<dyn SioPeer>>`、
  `link:Option<LinkPort>`（多人）。`multiplayer()` = `rcnt.15=0 && siocnt[13:12]=10`。
- 总线分发（`read`/`write` half-word）：`0120/0122`SIODATA32、`0128`SIOCNT、`012A`SIODATA8（普通数据/多人发送）、
  `0134`RCNT。`0140/0150/0154/0158`（JOY 区）与 `0136`（IR）无实现，读返回 0/write 忽略（`0136` 在零读表）。
- `tick_sio()`：多人 → 交 `LinkPort`；普通 → 逐位移位（64/8 拍每 bit，回环或 `SioPeer` 交换）。
- 没有任何 UART / General-Purpose / JOY 痕迹（grep 确认）。

## 模式选择（GBATEK 模式表，与多人文档一致）

```
R.15 R.14 S.13 S.12 Mode
0    x    0    0    Normal 8bit
0    x    0    1    Normal 32bit
0    x    1    0    Multiplay 16bit
0    x    1    1    UART (RS232)
1    0    x    x    General Purpose
1    1    x    x    JOY BUS
```

RCNT.15=1 时 SIOCNT 位 13-12 不参与选择（x）。

## 1. General-Purpose 模式（RCNT.15=1 且 RCNT.14=0）

SIO 引脚被当作 4bit 并行口。寄存器：`4000134h RCNT`（同一地址，语义切换）。

```
Bit  Expl.
0    SC Data Bit   (0=Loe, 1=High)
1    SD Data Bit
2    SI Data Bit
3    SO Data Bit
4    SC Direction  (0=Input, 1=Output)
5    SD Direction
6    SI Direction
7    SO Direction
8    SI Interrupt Enable (0=Disable, 1=Enable)
9-13 Not used
14   Must be "0" for General-Purpose Mode
15   Must be "1" for General-Purpose or JOYBUS Mode
```

- 数据位 0-3 可直接读写（输出 = 写入值，输入 = 对方驱动；本机无对端时输入读回 0 或内部上拉？——按无对端=0）。
- 方向位 4-7：写 1=输出（数据位由本机 latch 驱动），写 0=输入。
- bit8：SI 输入检测到 HIGH→LOW 边沿时请求 IRQ（普通 IRQ 由 IF.bit7 承载？GBATEK：General-Purpose 在 Stop 模式下也能触发——先按 IF 位机制，若实现复杂可仅记录）。
- 单机无对端：数据位读回 = 方向位为输出时取 latch，为输入时取 0（或上拉 1——选 0，理由：GBA 的 SO 输入浮空时读回 0，规避 ROM 对输入读 1 的依赖）。
- SIOCNT 在本模式无效果（仍可读写，位 12-13 决定其读取的位布局）。

**验收**：写入 0xFFFF → 读回 0xC1F0（数据/方向/bit8 保持，14 强制 0，15=1 保持）；输出位读回 latch；输入位读回 0；bit8 使能后 SI 置 1→0 触发 IF.bit7。

## 2. UART 模式（RCNT.15=0 且 SIOCNT[13:12]=11）

寄存器：
- `4000128h SIOCNT`（此模式下称 SCCNT_L）：
```
Bit  Expl.
0-1  Baud Rate (0-3: 9600,38400,57600,115200 bps)
2    CTS Flag    (0=Send always/blindly, 1=Send only when SC=LOW)
3    Parity Control (0=Even, 1=Odd)
4    Send Data Flag  (0=Not Full, 1=Full) (Read Only)
5    Receive Data Flag (0=Not Empty, 1=Empty) (Read Only)
6    Error Flag (0=No Error, 1=Error) (Read Only)
7    Data Length (0=7bits, 1=8bits)
8    FIFO Enable Flag (0=Disable, 1=Enable)
9    Parity Enable Flag (0=Disable, 1=Enable)
10   Send Enable Flag (0=Disable, 1=Enable)
11   Receive Enable Flag (0=Disable, 1=Enable)
12   Must be "1" for UART mode
13   Must be "1" for UART mode
14   IRQ Enable (0=Disable, 1=IRQ when any Bit 4/5/6 become set)
15   Not used (Read only, always 0)
```
- `400012Ah SIODATA8`（SCCNT_H）：收发 8bit 数据。
- `4000134h RCNT`：同普通模式，R.15=0。

工作方式（RS232 类似）：
- 发送：`send_enable(bit10)` 置 1 且 `send_buf` 写入（SIODATA8 写即锁存发送）→ 按波特率逐 bit 移出（经 SI 线，交叉接对端 SO）；FIFO 使能时发送队列，否则单字节。
- 接收：SO 线逐 bit 移入（本地 SIODATA8 → 读回）；接收队列在 `recv_enable` 置 1 时生效。
- flag：发送时 Send Data Flag=1（满）→完成清 0；接收时 Receive Data Flag=0(非空)→取走后置 1(空)。
- IRQ：bit14 使能时，bit4/5/6 任一从 0→1 触发。
- 波特率：9600/38400/57600/115200 bps。模拟不需要真实速率，采用「既定 tick 数 = 每 bit 拍数」映射（如 1 bit = 262144/波特 ×(1/frame)。建议：9600→26214 拍（约 262k/9600≈27），其他按比例；若嫌复杂可固定每 bit 64 拍并注明）。

**验收（两实例点对点）**：A 机 SIODATA8 写 0xAB（send_enable+recv_enable）→ tick 队列推进 → B 机 SIODATA8 读出 0xAB；flags 转移正确（Send Full → Not Full、Recv Empty → Not Empty）；IRQ enable 时 IF.bit7 触发。

## 3. JOY BUS 模式（RCNT.15=1 且 RCNT.14=1）

JOY BUS 是 GBA 作为**从机**与 GameCube（主机）通信的主从协议，GBA 不能主动发命令。单机模拟没有 NGC 主机，也没有 GBA 商业 ROM 依赖它。

寄存器：
- `4000140h JOYCNT`：
```
Bit  Expl.
0    Device Reset Flag (Command FFh) (Read/Acknowledge)
1    Receive Complete Flag (Command 14h or 15h?) (Read/Acknowledge)
2    Send Complete Flag (Command 15h or 14h?) (Read/Acknowledge)
3-5  Not used
6    IRQ when receiving a Device Reset Command (0=Disable, 1=Enable)
7-15 Not used
Bits 0-2 写 1 = 清零（acknowledge，同 IF 的 W1C 语义）
```
- `4000150h JOY_RECV`（4B，R/W）：接收数据（从主机）。
- `4000154h JOY_TRANS`（4B，R/W）：发送数据（回主机）。
- `4000158h JOYSTAT`：
```
Bit  Expl.
0    Not used
1    Receive Status Flag (0=Remote Side is/was receiving) (Read Only)
2    Not used
3    Send Status Flag (1=Remote Side is/was sending) (Read Only)
4-5  General Purpose Flag (Not assigned)
6-15 Not used
bit1 在本地写 JOY_TRANS 时自动置 1；bit3 在本地读 JOY_RECV 时自动复位
```

协议命令（从机收到的 5 字节帧，见 GBATEK）：
- `FFh` Device Reset → 回 00h 04h JOYSTAT低8
- `00h` Type/Status → 回 00h 04h JOYSTAT低8
- `15h` Write to GBA → 收 4 字节入 JOY_RECV → 回 JOYSTAT
- `14h` Read from GBA → 发 JOY_TRANS 4 字节 + JOYSTAT

**落地建议**：做「寄存器+协议状态机」骨架（JOYCNT W1C、JOY_RECV/TRANS 4B 锁存、JOYSTAT 位 1/3 联动、从机命令响应由 LinkCable 或注入的 JoyPeer 驱动），但**没有 NGC 主机端就不做往返实测**，协议响应以单元测试（注入命令字节流）覆盖。若嫌过重，可只做寄存器读写 + 文档注明「协议未测、无 ROM 依赖」。

## 风险与边界

- **UART 的 FIFO/CTS/奇偶**：商用 ROM 几乎不用 UART（它是给接外部 RS232 设备的）。做「单字节直通 + flags」即可，FIFO 深度、CTS 时序、奇偶校验标「未实现」。
- **General-Purpose 的 SI 中断**：SI 边沿中断在真实硬件 Stop 模式下唤醒，模拟器里没有 Stop 模型的话只做 IF 置位。
- **JOY BUS 无主机**：不引入 NGC 模拟，验收限寄存器语义。
- 与多人模式共用 rcnt 区：模式切换时清理对应状态（bits_left/divider/link 配置）。

## 拆解（供 Codex 执行）

- **B1 General-Purpose**：RCNT 位 4-7 方向、位 0-3 数据读写、bit8 SI 边沿 IRQ；mask：数据位按方向、方向位直接读写、bit9-13 恒 0、bit14 强制 0、bit15 保持写入。SIOCNT 无效果。tests 3-4 项。
- **B2 UART**：SIOCNT 位分派（位 0-1 波特率、2-11 控制位、12/13=1、14 IRQ、15=0）；SIODATA8 收发路径（send/recv enable、flags、IRQ）；单实例自环 + 两实例点对点回环测试。tests 4-6 项。
- **B3 JOY BUS 寄存器+协议骨架**：JOYCNT/STAT/TRANS/RECV 读写、W1C、位联动、命令状态机（注入字节流测试）。tests 3-4 项。
- 附：RCNT 模式选择函数补全 `uart()/general_purpose()/joy_bus()` 判定；总线读写在对应模式分流；tick 中 UART 的位推进走 SioPeer 交换或本地移位。

## 验证方式

`cargo test --offline --locked` 全绿 + 新增测试逐条过；不引入新依赖；不改 link.rs 现有多人路径。