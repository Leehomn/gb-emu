use crate::{Bus, Fault};
use crate::cpu_bus::{gamepak_rom, vacant_gamepak_halfword};
use std::collections::VecDeque;
use std::sync::{Mutex, atomic::{AtomicBool, AtomicU8, Ordering}};

#[derive(Default)]
struct Uart {
    tx: VecDeque<u8>,
    rx: Mutex<VecDeque<u8>>,
    pending: Option<u8>,
    tx_bit: u8,
    rx_bit: u8,
    rx_shift: u8,
    cycles: u16,
}

const LINE_CYCLES: u16 = 1232;
const HBLANK_START: u16 = 1006;
const LAST_TEXT_TILE_START: u16 = HBLANK_START - 3;
const FIRST_BG_FETCH_GROUP: u16 = 32;
const VISIBLE_LINES: u16 = 160;
const FRAME_LINES: u16 = 228;
const DISPLAY_DMA_FIRST_LINE: u16 = 2;
const DISPLAY_DMA_END_LINE: u16 = VISIBLE_LINES + DISPLAY_DMA_FIRST_LINE;
const PRESCALERS: [u16; 4] = [1, 64, 256, 1024];
const IRQ_REQUEST_DELAY: u8 = 4;
const HALT_WAKE_DELAY: u8 = 7;
const IME_IRQ_DELAY: u32 = 3;
const DMA_START_DELAY: u64 = 2;
const DMA_FINISH_DELAY: u32 = 2;
const SPRITE_START: u16 = 40;
const DISPLAY_LATCH_DOT: u16 = 40;
const FIRST_PALETTE_FETCH: u16 = 47;
const SPRITE_SHORT_BUDGET: u16 = 964;

#[derive(Clone, Copy, Default)]
struct SpriteFetch {
    index: usize,
    words_left: u8,
    pause: u16,
    read_next_attribute: bool,
    target_line: Option<u16>,
    budget: u16,
    pending: SpritePixels,
    pending_matrix: [i32; 4],
    matrix_base: usize,
    drawing: SpritePixels,
}

#[derive(Clone, Copy, Default)]
struct SpritePixels {
    remaining: u16,
    width: i32,
    height: i32,
    affine: bool,
    x: i32,
    y: i32,
    dx: i32,
    dy: i32,
    a0: u16,
    a1: u16,
    a2: u16,
    col: i32,
    row: i32,
}

// 跨行取数可能延续到目标行第 38 拍。奇偶行分别保存，避免启动下一行时覆盖本行。
struct SpriteLine {
    row: Option<u16>,
    pixels: [Option<(u8, u16, u16)>; crate::WIDTH],
    window: [bool; crate::WIDTH],
}

impl Default for SpriteLine {
    fn default() -> Self {
        Self { row: None, pixels: [None; crate::WIDTH], window: [false; crate::WIDTH] }
    }
}

impl SpriteLine {
    fn sample(&mut self, p: &SpritePixels, display: u16, mosaic: u16, vram: &[u8]) {
        let size = if p.a0 & 0x1000 == 0 { 1 } else { i32::from((mosaic >> 8) & 15) + 1 };
        for step in 0..if p.affine { 1 } else { 2 } {
            let col = p.col + step;
            let x = (i32::from(p.a1 & 511) + col) & 511;
            if x >= crate::WIDTH as i32 { continue; }
            let held = (x % size).min(col);
            let (u, v) = if p.affine {
                ((p.x - held * p.dx) >> 8, (p.y - held * p.dy) >> 8)
            } else {
                let u = if p.a1 & 0x1000 == 0 { col - held } else { p.width - 1 - col + held };
                let v = if p.a1 & 0x2000 == 0 { p.row } else { p.height - 1 - p.row };
                (u, v)
            };
            if !(0..p.width).contains(&u) || !(0..p.height).contains(&v) { continue; }
            let index = Bus::sprite_index(vram, display & 0x40 != 0, p.a0, usize::from(p.a2 & 1023), p.width, u, v);
            if index == 0 { continue; }
            let x = x as usize;
            if p.a0 & 0x0c00 == 0x0800 {
                self.window[x] = true;
            } else if self.pixels[x].is_none_or(|(_, _, prev)| (p.a2 & 0xc00) < (prev & 0xc00)) {
                self.pixels[x] = Some((index, p.a0, p.a2));
            }
        }
    }
}

impl Hardware {
    pub(super) fn visit_sprite_line(&self, y: u16, window: bool, range: &std::ops::Range<usize>,
        mut visit: impl FnMut(usize, u8, u16, u16)) -> bool {
        let line = &self.sprite_lines[usize::from(y & 1)];
        if line.row != Some(y) { return false; }
        for x in range.clone() {
            if window {
                if line.window[x] { visit(x, 1, 0x800, 0); }
            } else if let Some((index, a0, a2)) = line.pixels[x] {
                visit(x, index, a0, a2);
            }
        }
        true
    }
}

impl SpriteFetch {
    fn start(&mut self, line: u16, display: u16) {
        let next = (line + 1) % FRAME_LINES;
        *self = Self {
            target_line: (next < VISIBLE_LINES).then_some(next),
            budget: if display & 0x20 != 0 { SPRITE_SHORT_BUDGET } else { LINE_CYCLES },
            ..Self::default()
        };
    }

    fn step(&mut self, display: u16, oam: &[u8; 1024], mosaic: u16, dot: u16,
        output: Option<(&[u8], &mut SpriteLine)>) -> (bool, bool) {
        if dot % 2 != 0 { return (false, false); }
        let Some(row) = self.target_line else { return (false, false); };
        let elapsed = (dot + LINE_CYCLES - SPRITE_START) % LINE_CYCLES;
        // 强制空白抑制画面输出，精灵启用位单独控制精灵引擎。
        if elapsed >= self.budget || display & 0x1000 == 0 {
            return (false, false);
        }

        let pixels = &mut self.drawing;
        let mut vram = false;
        if pixels.remaining > 0 && !(pixels.affine && self.read_next_attribute) {
            vram = (!pixels.affine || ((0..pixels.width).contains(&(pixels.x >> 8))
                && (0..pixels.height).contains(&(pixels.y >> 8))))
                && ((display & 7) < 3 || (pixels.a2 & 1023) >= 512);
            // 仅真实时钟推进提交像素，等待周期预测使用副本且不写入缓冲。
            if let Some((memory, line)) = output {
                if (display & 7) < 3 || (pixels.a2 & 1023) >= 512 {
                    line.sample(pixels, display, mosaic, memory);
                }
            }
            pixels.col += if pixels.affine { 1 } else { 2 };
            pixels.x += pixels.dx;
            pixels.y += pixels.dy;
            pixels.remaining -= 1;
        }

        // 取下一项的前两个属性可以与上一项的像素读取重叠。
        if self.pause > 0 && !self.read_next_attribute {
            self.pause -= 1;
            return (false, vram);
        }
        self.read_next_attribute = false;
        if self.index >= 128 { return (false, vram); }
        let entry = &oam[self.index * 8..][..8];
        let attr = |i: usize| u16::from_le_bytes([entry[i], entry[i + 1]]);
        if self.words_left != 0 {
            if self.words_left == if self.pending.affine { 5 } else { 1 } {
                self.pending.a2 = attr(4);
            } else {
                let component = usize::from(4 - self.words_left);
                let offset = self.matrix_base + component * 8;
                self.pending_matrix[component] = i32::from(i16::from_le_bytes([
                    oam[offset], oam[offset + 1],
                ]));
            }
            self.words_left -= 1;
            if self.words_left == 0 {
                let mut pixels = self.pending;
                if pixels.affine {
                    let [pa, pb, pc, pd] = self.pending_matrix;
                    let (x, y) = (pixels.x, pixels.y);
                    pixels.x = pa * x + pb * y + (pixels.width << 7);
                    pixels.y = pc * x + pd * y + (pixels.height << 7);
                    pixels.dx = pa;
                    pixels.dy = pc;
                }
                self.pause = pixels.remaining.saturating_sub(if pixels.affine { 1 } else { 2 });
                self.drawing = pixels;
                self.index += 1;
                self.read_next_attribute = true;
            }
            return (true, vram);
        }

        let (a0, a1) = (attr(0), attr(2));
        self.index += 1;
        if a0 & 0x0300 == 0x0200 || a0 & 0x0C00 == 0x0C00 { return (true, vram); }
        let Some((width, height)) = Bus::sprite_size(a0, a1) else { return (true, vram); };
        let affine = a0 & 0x0100 != 0;
        let scale = if a0 & 0x0200 != 0 { 2 } else { 1 };
        let local_y = i32::from(row.wrapping_sub(a0 & 255) & 255);
        if local_y >= height * scale { return (true, vram); }
        let x = i32::from(a1 & 511);
        let clip = if x >= 240 { (512 - x) & if affine { !0 } else { !1 } } else { 0 };
        let visible = width * scale - clip;
        if visible <= 0 { return (true, vram); }
        let sample_row = if a0 & 0x1000 != 0 {
            (local_y - i32::from(row) % (i32::from(mosaic >> 12) + 1)).max(0)
        } else { local_y };
        let mut pixels = SpritePixels {
            width, height, affine, a0, a1, col: clip, row: sample_row, ..SpritePixels::default()
        };
        if affine {
            pixels.x = clip - width * scale / 2;
            // 仿射精灵窗口的总线取数位置不受垂直马赛克影响。
            let fetch_row = if a0 & 0x0c00 == 0x0800 { local_y } else { sample_row };
            pixels.y = fetch_row - height * scale / 2;
            self.matrix_base = usize::from((a1 >> 9) & 31) * 32 + 6;
        }
        pixels.remaining = if affine { visible } else { visible / 2 } as u16;
        self.pending = pixels;
        self.words_left = if affine { 5 } else { 1 };
        self.index -= 1;
        (true, vram)
    }
}

#[derive(Clone, Copy, Default)]
pub(crate) enum PowerMode {
    #[default]
    Running,
    Halt,
    Stop,
}

#[derive(Default)]
pub(crate) struct Timer {
    reload: u16,
    count: u16,
    control: u16,
    starting: bool,
}

#[derive(Clone, Copy, Default)]
struct Dma {
    source: u32,
    dest: u32,
    count: u16,
    control: u16,
    current_source: u32,
    current_dest: u32,
    remaining: u32,
    ready_at: u64,
    sequential: bool,
    latch: u32,
}

impl Dma {
    fn sound_destination(&self, channel: usize) -> Option<u32> {
        let dest = self.current_dest & !3;
        (matches!(channel, 1 | 2) && self.control & 0xB000 == 0xB000
            && matches!(dest, 0x0400_00A0 | 0x0400_00A4)).then_some(dest)
    }

    fn width(&self, channel: usize) -> u32 {
        if self.sound_destination(channel).is_some() || self.control & 0x0400 != 0 { 4 } else { 2 }
    }
}

enum DmaPhase {
    Read,
    Write(u32),
    Complete,
}

struct DmaUnit {
    channel: usize,
    cycles: u32,
    phase: DmaPhase,
    uses_gamepak: bool,
}

// 同一组取数时隙用于显存争用和逐行输出。相位 0 取地图项，其余取图案半字。
fn text_fetch_phase(dot: u16, scroll: u16, depth8: bool) -> Option<u16> {
    if dot > LAST_TEXT_TILE_START + 28 { return None; }
    let step = dot / 4 + (scroll & 7);
    if step < 8 { return None; }
    let phase = step % 8;
    if phase == 0 { return (dot <= HBLANK_START).then_some(0); }
    let data = phase == 1 || phase == 5 || (depth8 && phase % 2 == 1);
    (data && dot - phase * 4 <= LAST_TEXT_TILE_START).then_some(phase)
}

pub(crate) struct BackgroundLine {
    through: u16,
    pub(super) bitmap: [Option<crate::BitmapSample>; crate::WIDTH],
    // 只在两次同步恰好分开地址拍和数据拍时，才需跨区间保留地址。
    affine_pending: [Option<(usize, Option<usize>)>; 2],
    tile: [Option<(u16, crate::TextTile)>; 4],
    // None 表示该列尚未取数，Some(0) 是已锁存的透明像素。
    pub(crate) indices: [[Option<u8>; crate::WIDTH]; 4],
}

impl Default for BackgroundLine {
    fn default() -> Self {
        Self {
            through: 0,
            bitmap: [None; crate::WIDTH],
            affine_pending: [None; 2],
            tile: [None; 4],
            indices: [[None; crate::WIDTH]; 4],
        }
    }
}

#[derive(Default)]
pub(crate) struct Hardware {
    line: u16,
    sprites: SpriteFetch,
    sprite_lines: Box<[SpriteLine; 2]>,
    pub(crate) backgrounds: BackgroundLine,
    display_latch: [u16; 3],
    pub(crate) frame: u64,
    dot: u16,
    display_irq: u16,
    enable: u16,
    flags: u16,
    master: bool,
    master_history: u8,
    irq_age: u8,
    prescaled_irq_edge: bool,
    pub(crate) waitcnt: u16,
    pub(crate) power: PowerMode,
    post_boot: u16,
    key_control: u16,
    keys_match: bool,
    timers: [Timer; 4],
    dma: [Dma; 4],
    dma_pending: u8,
    dma_unit: Option<DmaUnit>,
    dma_last_access: bool,
    pub(crate) dma_bus_value: u32,
    clock: u64,
    pub(crate) sio_peer: Option<Box<dyn crate::SioPeer>>,
    link: Option<crate::link::LinkPort>,
    multi_send: u16,
    sio_data: u32,
    sio_byte: u8,
    sio_high: u8, // 发送寄存器高字节可读写，普通 8 位传输只移低字节。
    sio_control: u16,
    pub(crate) rcnt: u16,
    joy_control: u8,
    joy_status: AtomicU8,
    joy_data: [u8; 8], // RECV followed by TRANS in bus byte order.
    gp_si: bool,
    uart_state: Uart,
    uart_read_irq: AtomicBool,
    sio_bits_left: u8,
    sio_divider: u8,
    sound_on: bool,
    sound_control: u16,
    psg: crate::audio::Psg,
    sound_bias: Option<u16>,
    fifo: [VecDeque<i8>; 2],
    pcm: [i8; 2],
    sample_phase: u16,
    samples: Vec<[i16; 2]>,
}

impl Hardware {
    pub(crate) fn initialize_display_latch(&mut self, value: u16) {
        if self.clock == 0 { self.display_latch.fill(value); }
    }

    pub(crate) fn latched_display_control(&self, current: u16, layers: u16) -> u16 {
        let latched = self.display_latch[0];
        // 开启图层需同时匹配当前值与锁存值，任一强制空白位都会屏蔽输出。
        (current & !layers) | (current & latched & layers) | (latched & 0x0080)
    }
    pub(crate) fn background_vram_cycles(&self, halfwords: u16, fetch_slots: u8) -> u32 {
        if self.line >= VISIBLE_LINES { return u32::from(halfwords); }
        let mut dot = self.dot + 1;
        for _ in 0..halfwords {
            if (FIRST_BG_FETCH_GROUP..HBLANK_START).contains(&dot) {
                if fetch_slots == 0b1111 {
                    // 双仿射背景连续取数，直接跳到消隐的第一个空位。
                    dot = HBLANK_START;
                } else {
                    while dot < HBLANK_START && fetch_slots & (1 << (dot % 4)) != 0 {
                        dot += 1;
                    }
                }
            }
            dot += 1;
        }
        u32::from(dot - self.dot - 1)
    }

    pub(crate) fn visible_write_position(&self) -> Option<(usize, usize)> {
        if self.line >= VISIBLE_LINES || self.dot >= HBLANK_START {
            return None;
        }
        // 像素每四拍完成一个。可见区画完后，还要等到第 1006 拍才进入 HBlank。
        Some((usize::from(self.line), usize::from(self.dot / 4).min(crate::WIDTH)))
    }

    fn vblank(&self) -> bool {
        (VISIBLE_LINES..FRAME_LINES - 1).contains(&self.line)
    }

    fn matched(&self) -> bool {
        self.line == self.display_irq >> 8
    }

    pub(crate) fn irq_pending(&self) -> bool {
        self.master_history & (1 << (IME_IRQ_DELAY - 1)) != 0
            && self.enable & self.interrupt_flags() != 0
            && self.irq_age + u8::from(self.prescaled_irq_edge) >= IRQ_REQUEST_DELAY
    }

    pub(crate) fn set_power(&mut self, control: u8) {
        self.power = if control & 0x80 != 0 { PowerMode::Stop } else { PowerMode::Halt };
    }

    pub(crate) fn set_post_boot(&mut self, value: u8) {
        self.post_boot |= u16::from(value & 1);
    }

    pub(crate) fn update_keys(&mut self, input: u16) {
        let mask = self.key_control & 0x03FF;
        let pressed = !input & mask;
        let matched = if self.key_control & 0x8000 != 0 {
            mask != 0 && pressed == mask
        } else {
            pressed != 0
        };
        if !self.keys_match && matched && self.key_control & 0x4000 != 0 {
            self.flags |= 0x1000;
        }
        self.keys_match = matched && self.key_control & 0x4000 != 0;
    }

    pub(crate) fn wake_cpu(&mut self) {
        let wake = match self.power {
            PowerMode::Running => false,
            // HALT 等中断请求完成延迟，IME 只决定是否进入中断处理器。
            PowerMode::Halt => self.enable & self.interrupt_flags() != 0 && self.irq_age >= HALT_WAKE_DELAY,
            PowerMode::Stop => self.enable & self.interrupt_flags() & 0x3080 != 0,
        };
        if wake { self.power = PowerMode::Running; }
    }

    pub(crate) fn read(&self, addr: u32) -> Option<u16> {
        Some(match addr {
            0x0400_0004 => self.display_irq | u16::from(self.vblank())
                | (u16::from(self.dot >= HBLANK_START) << 1) | (u16::from(self.matched()) << 2),
            0x0400_0006 => self.line,
            0x0400_0100..=0x0400_010E => {
                let timer = &self.timers[((addr - 0x0400_0100) / 4) as usize];
                if addr & 2 == 0 { timer.count } else { timer.control }
            }
            0x0400_00B0..=0x0400_00DE => {
                let offset = addr - 0x0400_00B0;
                match offset % 12 {
                    8 => 0,
                    10 => self.dma[(offset / 12) as usize].control,
                    _ => return None,
                }
            }
            0x0400_0060..=0x0400_0080 | 0x0400_0090..=0x0400_009E => self.psg.read(addr),
            0x0400_0082 => self.sound_control,
            0x0400_0084 => (u16::from(self.sound_on) << 7) | self.psg.status(),
            0x0400_0088 => self.bias_control(),
            0x0400_0120..=0x0400_0126 if self.multiplayer() => {
                let slot = ((addr - 0x0400_0120) / 2) as usize;
                self.link.as_ref().map_or(0, |port| port.received(slot))
            }
            0x0400_0128 if self.uart() => self.sio_control | self.uart_status(),
            0x0400_012A if self.uart() => {
                if self.sio_control & 0x0800 == 0 { u16::from(self.sio_byte) } else {
                    let mut rx = self.uart_state.rx.lock().unwrap();
                    let byte = rx.pop_front();
                    if byte.is_some() && rx.is_empty() && self.sio_control & 0x4000 != 0 {
                        self.uart_read_irq.store(true, Ordering::Relaxed);
                    }
                    u16::from(byte.unwrap_or(0))
                }
            }
            0x0400_0128 if self.multiplayer() => match &self.link {
                Some(port) => (self.sio_control & 0x6f03) | port.status(),
                None => self.sio_control | 0x0c,
            },
            0x0400_012A if self.multiplayer() => self.multi_send,
            0x0400_0120..=0x0400_0123 if !self.normal_32() => 0,
            0x0400_0124..=0x0400_0126 => 0,
            0x0400_0120 => self.sio_data as u16,
            0x0400_0122 => (self.sio_data >> 16) as u16,
            0x0400_0128 => {
                // The loopback cable connects the outgoing SO level to SI.
                let si = if self.sio_bits_left == 0 || self.sio_control & 1 == 0 {
                    (self.sio_control >> 3) & 1
                } else if self.sio_peer.is_none() {
                    // 无对端时输入脚上拉，数据通路仍按本地回环移位。
                    1
                } else if self.sio_control & 0x1000 != 0 {
                    (self.sio_data >> 31) as u16
                } else {
                    u16::from(self.sio_byte >> 7)
                };
                self.sio_control | (si << 2)
            }
            0x0400_012A => u16::from_le_bytes([self.sio_byte, self.sio_high]),
            0x0400_0134 if self.general_purpose() => {
                let outputs = self.rcnt >> 4 & 15;
                let si = u16::from(self.sio_peer.is_some() && self.gp_si) << 2;
                (self.rcnt & 0x81f0) | (self.rcnt & outputs) | (si & !outputs)
            }
            0x0400_0134 => {
                let pins = if self.joy_bus() { 0xc } else if self.multiplayer() || self.uart() { 0xf } else { 5 };
                (self.rcnt & 0xc1f0) | pins
            }
            0x0400_0140 => u16::from(self.joy_control),
            0x0400_0150..=0x0400_0152 if self.joy_bus() => {
                let offset = (addr - 0x0400_0150) as usize;
                self.joy_status.fetch_and(!2, Ordering::Relaxed);
                u16::from_le_bytes([self.joy_data[offset], self.joy_data[offset + 1]])
            }
            0x0400_0150..=0x0400_0156 => 0,
            0x0400_0158 if self.joy_bus() => u16::from(self.joy_status.load(Ordering::Relaxed)),
            0x0400_0132 => self.key_control,
            0x0400_0200 => self.enable,
            0x0400_0202 => self.interrupt_flags(),
            0x0400_0204 => self.waitcnt,
            0x0400_0208 => u16::from(self.master),
            0x0400_0300 => self.post_boot,
            0x0400_0086 | 0x0400_008A | 0x0400_0136 | 0x0400_0142 | 0x0400_015A
                | 0x0400_0206 | 0x0400_020A | 0x0400_0302 => 0,
            _ => return None,
        })
    }

    pub(crate) fn write(&mut self, addr: u32, value: u16) -> bool {
        match addr {
            0x0400_0004 => {
                let before = self.matched();
                self.display_irq = value & 0xFF38;
                if !before && self.matched() && value & 0x20 != 0 { self.flags |= 4; }
            }
            0x0400_0100..=0x0400_010E => {
                let i = ((addr - 0x0400_0100) / 4) as usize;
                let t = &mut self.timers[i];
                if addr & 2 == 0 {
                    // 读 TMxCNT_L 得到计数，写 TMxCNT_L 只设置下次重载的值。
                    t.reload = value;
                } else {
                    if t.control & 0x80 == 0 && value & 0x80 != 0 {
                        t.count = t.reload;
                        t.starting = true;
                    }
                    t.control = value & if i == 0 { 0xC3 } else { 0xC7 };
                }
            }
            0x0400_00B0..=0x0400_00DE => {
                let offset = addr - 0x0400_00B0;
                let i = (offset / 12) as usize;
                let d = &mut self.dma[i];
                match offset % 12 {
                    0 => d.source = (d.source & 0xFFFF_0000) | u32::from(value),
                    2 => d.source = (d.source & 0xFFFF) | (u32::from(value & if i == 0 {0x07FF} else {0x0FFF}) << 16),
                    4 => d.dest = (d.dest & 0xFFFF_0000) | u32::from(value),
                    6 => d.dest = (d.dest & 0xFFFF) | (u32::from(value & if i == 3 {0x0FFF} else {0x07FF}) << 16),
                    8 => d.count = value & if i == 3 {0xFFFF} else {0x3FFF},
                    10 => {
                        let enabled = value & 0x8000 != 0;
                        if d.control & 0x8000 == 0 && enabled {
                            d.current_source = d.source;
                            d.current_dest = d.dest;
                            d.remaining = dma_count(d.count, i);
                        } else if !enabled {
                            self.dma_pending &= !(1 << i);
                            if self.dma_unit.as_ref().is_some_and(|unit| unit.channel == i) {
                                self.dma_unit = None;
                            }
                        }
                        let start_now = d.control & 0x8000 == 0 && enabled && value & 0x3000 == 0;
                        d.control = value & if i == 3 {0xFFE0} else {0xF7E0};
                        if start_now { self.queue_dma(i); }
                    }
                    _ => unreachable!(),
                }
            }
            0x0400_0060..=0x0400_0080 | 0x0400_0090..=0x0400_009E => {
                self.psg.write(addr, value, 0xFFFF, self.sound_on);
            }
            0x0400_0082 => {
                self.sound_control = value & 0x770F;
                for i in 0..2 {
                    if value & (1 << (11 + i * 4)) != 0 {
                        self.fifo[i].clear();
                        self.pcm[i] = 0;
                    }
                }
            }
            0x0400_0084 => {
                self.sound_on = value & 0x80 != 0;
                if !self.sound_on {
                    self.fifo.iter_mut().for_each(VecDeque::clear);
                    self.pcm = [0; 2];
                    self.psg.reset();
                }
            }
            0x0400_0088 => self.sound_bias = Some(value & 0xC3FE),
            0x0400_00A0..=0x0400_00A6 => {
                let fifo = &mut self.fifo[((addr - 0x0400_00A0) / 4) as usize];
                for byte in value.to_le_bytes() {
                    if fifo.len() < 32 { fifo.push_back(byte as i8); }
                }
            }
            0x0400_0120..=0x0400_0123 if !self.normal_32() => {}
            0x0400_0124..=0x0400_0126 => {}
            0x0400_012A if self.multiplayer() => {
                self.multi_send = value;
                self.configure_link(false);
            }
            0x0400_0120 => self.sio_data = (self.sio_data & 0xFFFF_0000) | u32::from(value),
            0x0400_0122 => self.sio_data = (self.sio_data & 0xFFFF) | (u32::from(value) << 16),
            0x0400_0128 => self.write_sio_control(value),
            0x0400_012A if self.uart() => {
                if self.sio_control & 0x0400 != 0 { self.enqueue_uart(value as u8); }
                else { self.uart_state.pending = Some(value as u8); }
            }
            0x0400_012A => [self.sio_byte, self.sio_high] = value.to_le_bytes(),
            0x0400_0140 => {
                self.joy_control = (self.joy_control & 7 & !(value as u8)) | (value as u8 & 0x40);
            }
            0x0400_0154..=0x0400_0156 if self.joy_bus() => {
                self.write_joy_data(addr, &value.to_le_bytes());
            }
            0x0400_0150..=0x0400_0156 => {}
            0x0400_0158 if self.joy_bus() => {}
            0x0400_0134 => self.write_rcnt(value),
            0x0400_0132 => self.key_control = value & 0xC3FF,
            0x0400_0200 => self.enable = value & 0x3FFF,
            0x0400_0202 => {
                self.flags &= !value;
                if value & 0x80 != 0 {
                    self.uart_read_irq.store(false, Ordering::Relaxed);
                    if let Some(port) = &self.link { port.clear_irq(); }
                }
            }
            0x0400_0204 => self.waitcnt = value & 0x5FFF,
            0x0400_0208 => self.master = value & 1 != 0,
            0x0400_0300 => {
                self.post_boot |= value & 1;
                self.set_power((value >> 8) as u8);
            }
            _ => return false,
        }
        if self.enable & self.interrupt_flags() == 0 {
            self.irq_age = 0;
            self.prescaled_irq_edge = false;
        }
        true
    }

    pub(crate) fn write_audio_byte(&mut self, addr: u32, value: u8) -> bool {
        let half = addr & !1;
        let shift = (addr & 1) * 8;
        let mask = 0xFF << shift;
        let half_value = u16::from(value) << shift;
        match half {
            0x0400_0060..=0x0400_0080 | 0x0400_0090..=0x0400_009E => {
                self.psg.write(half, half_value, mask, self.sound_on);
                true
            }
            0x0400_0082 | 0x0400_0084 | 0x0400_0088 => {
                let before = self.read(half).unwrap_or(0);
                self.write(half, (before & !mask) | half_value)
            }
            0x0400_00A0..=0x0400_00A6 => {
                let fifo = &mut self.fifo[((addr - 0x0400_00A0) / 4) as usize];
                if fifo.len() < 32 { fifo.push_back(value as i8); }
                true
            }
            _ => false,
        }
    }

    fn bias_control(&self) -> u16 {
        self.sound_bias.unwrap_or(0x0200)
    }

    fn output_sample(&self) -> [i16; 2] {
        let control = self.bias_control();
        let bias = (control & 0x03fe) as i16;
        let shift = 1 + (control >> 14);
        self.level().map(|level| {
            let dac = (level + bias).clamp(0, 1023);
            let pwm = dac >> shift;
            ((pwm << shift) - 512) * 64
        })
    }

    fn level(&self) -> [i16; 2] {
        if !self.sound_on { return [0; 2]; }
        let mut stereo = self.psg.mix(self.sound_control);
        for i in 0..2 {
            let value = i16::from(self.pcm[i]) * if self.sound_control & (4 << i) != 0 { 4 } else { 2 };
            if self.sound_control & (0x0200 << (4 * i)) != 0 { stereo[0] += value; }
            if self.sound_control & (0x0100 << (4 * i)) != 0 { stereo[1] += value; }
        }
        stereo
    }

    fn interrupt_flags(&self) -> u16 {
        self.flags | (u16::from(self.uart_read_irq.load(Ordering::Relaxed) || self.link.as_ref().is_some_and(|port| port.irq())) << 7)
    }

    pub(crate) fn attach_link(&mut self, port: crate::link::LinkPort) {
        self.flags = self.interrupt_flags();
        self.link = Some(port);
        self.configure_link(false);
    }

    pub(crate) fn joy_bus(&self) -> bool { self.rcnt & 0xc000 == 0xc000 }

    pub(crate) fn write_joy_data(&mut self, addr: u32, bytes: &[u8]) {
        let offset = (addr - 0x0400_0150) as usize;
        self.joy_data[offset..offset + bytes.len()].copy_from_slice(bytes);
        if offset >= 4 { *self.joy_status.get_mut() |= 8; }
    }

    pub(crate) fn joy_receive_frame(&mut self, cmd: u8, payload: &[u8]) -> Option<Vec<u8>> {
        if !self.joy_bus() { return None; }
        let status = self.joy_status.get_mut();
        match (cmd, payload) {
            (0x00, []) => Some(vec![0, 4, *status]),
            (0x15, data) if data.len() == 4 => {
                self.joy_data[..4].copy_from_slice(data);
                self.joy_control |= 2;
                *status |= 2;
                Some(vec![*status])
            }
            (0x14, []) => {
                self.joy_control |= 4;
                *status &= !8;
                let mut reply = self.joy_data[4..].to_vec();
                reply.push(*status);
                Some(reply)
            }
            (0xff, []) => {
                self.joy_data[..4].fill(0);
                *status = 0;
                self.joy_control = (self.joy_control & 0x40) | 1;
                if self.joy_control & 0x40 != 0 { self.flags |= 0x80; }
                Some(vec![0, 4, *status])
            }
            _ => None,
        }
    }

    fn general_purpose(&self) -> bool { self.rcnt & 0xc000 == 0x8000 }

    pub(crate) fn uart(&self) -> bool {
        self.rcnt & 0x8000 == 0 && self.sio_control & 0x3000 == 0x3000
    }

    fn write_rcnt(&mut self, value: u16) {
        let old = self.rcnt;
        let gp = value & 0xc000 == 0x8000;
        self.rcnt = value & if gp { 0x81ff } else { 0xc1f0 };
        if (old ^ value) & 0x8000 != 0 || (value & 0x8000 != 0 && (old ^ value) & 0x4000 != 0) {
            self.sio_bits_left = 0;
            self.sio_divider = 0;
            if self.sio_control & 0x3000 != 0x3000 { self.sio_control &= !0x80; }
            self.uart_state = Uart::default();
            self.gp_si = false;
        } else if gp && self.sio_peer.is_none() && old & 0x44 == 4 && value & 0x144 == 0x100 {
            // A disconnected endpoint can inject SI edges through its pin latch.
            self.flags |= 0x80;
        }
        self.configure_link(false);
    }

    fn uart_status(&self) -> u16 {
        (u16::from(!self.uart_state.tx.is_empty()) << 4)
            | (u16::from(self.uart_state.rx.lock().unwrap().is_empty()) << 5)
    }

    fn enqueue_uart(&mut self, byte: u8) {
        if self.uart_state.tx.is_empty() {
            self.uart_state.cycles = 0;
            if self.sio_control & 0x4000 != 0 { self.flags |= 0x80; }
        }
        self.uart_state.tx.push_back(byte);
    }

    fn tick_uart(&mut self) {
        let control = self.sio_control;
        let state = &mut self.uart_state;
        let sending = control & 0x400 != 0 && !state.tx.is_empty();
        if !sending && (control & 0x800 == 0 || self.sio_peer.is_none()) { return; }
        state.cycles += 1;
        if state.cycles < [1747, 437, 291, 146][usize::from(control & 3)] { return; }
        state.cycles = 0;
        let width = if control & 0x80 != 0 { 8 } else { 7 };
        let incoming = if sending {
            let bit = state.tx[0] & (1 << state.tx_bit) != 0;
            state.tx_bit += 1;
            if state.tx_bit == width {
                state.tx.pop_front();
                state.tx_bit = 0;
            }
            Some(self.sio_peer.as_mut().map_or(bit, |peer| peer.exchange_bit(bit)))
        } else {
            self.sio_peer.as_mut().and_then(|peer| peer.receive_bit())
        };
        if let Some(bit) = incoming.filter(|_| control & 0x800 != 0) {
            state.rx_shift |= u8::from(bit) << state.rx_bit;
            state.rx_bit += 1;
            if state.rx_bit == width {
                self.sio_byte = state.rx_shift;
                state.rx.get_mut().unwrap().push_back(state.rx_shift);
                state.rx_shift = 0;
                state.rx_bit = 0;
            }
        }
    }

    pub(crate) fn multiplayer(&self) -> bool {
        self.rcnt & 0x8000 == 0 && self.sio_control & 0x3000 == 0x2000
    }

    fn configure_link(&self, start: bool) {
        if let Some(port) = &self.link {
            port.configure(self.multiplayer(), self.sio_control & 0x4000 != 0, self.multi_send, start);
        }
    }

    fn normal_32(&self) -> bool {
        self.rcnt & 0x8000 == 0 && self.sio_control & 0x3000 == 0x1000
    }

    fn sio_period(&self) -> u8 {
        if self.sio_control & 2 == 0 { 64 } else { 8 }
    }

    fn write_sio_control(&mut self, value: u16) {
        let previous = self.sio_control;
        if (previous ^ value) & 0x3000 != 0 {
            self.uart_state = Uart::default();
            self.sio_bits_left = 0;
            self.sio_divider = 0;
        }
        self.sio_control = value & if value & 0x3000 == 0x3000 { 0x7f8f } else { 0x7f8b };
        if self.rcnt & 0x8000 != 0 { return; }
        if self.uart() {
            self.configure_link(false);
            if (previous ^ value) & 0x80 != 0 {
                self.uart_state.tx_bit = 0;
                self.uart_state.cycles = 0;
            }
            if (previous ^ value) & 0x880 != 0 {
                self.uart_state.rx_bit = 0;
                self.uart_state.rx_shift = 0;
            }
            if value & 0x400 != 0 {
                if let Some(byte) = self.uart_state.pending.take() { self.enqueue_uart(byte); }
            }
            return;
        }
        if self.multiplayer() {
            self.sio_control &= 0x6f83;
            self.sio_bits_left = 0;
            let start = value & 0x80 != 0;
            self.configure_link(start);
            return;
        }
        self.configure_link(false);
        if value & 0x2080 != 0x0080 {
            self.sio_control &= !0x80;
            self.sio_bits_left = 0;
        } else if (previous ^ value) & 0x3081 != 0 {
            self.sio_bits_left = if value & 0x1000 == 0 { 8 } else { 32 };
            // 内部时钟首次移位前有两拍启动时间，后续位沿用原周期。
            self.sio_divider = self.sio_period() + 2;
        }
    }

    fn tick_sio(&mut self) {
        if self.rcnt & 0x8000 != 0 {
            if self.general_purpose() {
                let so = self.rcnt & 0x88 == 0x88;
                let si = self.sio_peer.as_mut().is_some_and(|peer| peer.exchange_bit(so));
                if self.rcnt & 0x140 == 0x100 && self.gp_si && !si { self.flags |= 0x80; }
                self.gp_si = si;
            }
            return;
        }
        if self.uart() { self.tick_uart(); return; }
        if self.multiplayer() {
            if let Some(port) = &self.link { port.tick(); }
            return;
        }
        if self.sio_bits_left == 0 || self.sio_control & 1 == 0 { return; }
        self.sio_divider -= 1;
        if self.sio_divider != 0 { return; }
        self.sio_divider = self.sio_period();
        let wide = self.sio_control & 0x1000 != 0;
        let outgoing = if wide { self.sio_data >> 31 != 0 } else { self.sio_byte >> 7 != 0 };
        let incoming = self.sio_peer.as_mut().map_or(outgoing, |peer| peer.exchange_bit(outgoing));
        if wide {
            self.sio_data = (self.sio_data << 1) | u32::from(incoming);
        } else {
            self.sio_byte = (self.sio_byte << 1) | u8::from(incoming);
        }
        self.sio_bits_left -= 1;
        if self.sio_bits_left == 0 {
            self.sio_control &= !0x80;
            if self.sio_control & 0x4000 != 0 { self.flags |= 1 << 7; }
        }
    }

    fn tick(&mut self) -> Option<u16> {
        self.clock = self.clock.wrapping_add(1);
        // IME 可立即读回，CPU 的 IRQ 输入在后续周期采样。
        self.master_history = (self.master_history << 1) | u8::from(self.master);
        if self.enable & self.interrupt_flags() == 0 {
            self.irq_age = 0;
            self.prescaled_irq_edge = false;
        } else if self.irq_age < HALT_WAKE_DELAY {
            self.irq_age += 1;
        }
        self.tick_sio();
        let mut overflow = false;
        let mut sound_requests = 0u8;
        let link_irq = self.interrupt_flags() & 0x80;
        for (i, t) in self.timers.iter_mut().enumerate() {
            if t.control & 0x80 == 0 { overflow = false; continue; }
            // 控制寄存器的启动效果在下一拍生效。
            if std::mem::take(&mut t.starting) { overflow = false; continue; }
            let clock = if t.control & 4 != 0 { overflow } else {
                // 各定时器共用系统分频，启停不会重置分频相位。
                let divisor = u64::from(PRESCALERS[(t.control & 3) as usize]);
                self.clock & (divisor - 1) == 0
            };
            overflow = clock && t.count == u16::MAX;
            if overflow {
                t.count = t.reload;
                if i < 2 && self.sound_on {
                    for j in 0..2 {
                        if usize::from(self.sound_control >> (10 + j * 4) & 1) == i {
                            self.pcm[j] = self.fifo[j].pop_front().unwrap_or(0);
                            if self.fifo[j].len() <= 16 { sound_requests |= 1 << j; }
                        }
                    }
                }
                if t.control & 0x40 != 0 {
                    let irq = 1 << (3 + i);
                    if self.enable & irq != 0 && self.enable & (self.flags | link_irq) == 0 {
                        // Use the divider edge for CPU IRQ sampling and keep HALT on its own delay.
                        self.prescaled_irq_edge = matches!(t.control & 7, 1..=3)
                            && matches!(self.power, PowerMode::Running);
                    }
                    self.flags |= irq;
                }
            } else if clock {
                t.count += 1;
            }
        }

        if sound_requests != 0 {
            self.trigger_sound_dma(sound_requests);
        }
        if self.sound_on { self.psg.tick(); }
        // The player consumes 32768 Hz. Higher PWM modes currently model depth only.
        self.sample_phase += 1;
        if self.sample_phase == 512 {
            self.sample_phase = 0;
            if self.samples.len() < 32768 {
                self.samples.push(self.output_sample());
            }
        }
        self.dot += 1;
        if self.dot == HBLANK_START {
            if self.display_irq & 0x10 != 0 { self.flags |= 2; }
            if (DISPLAY_DMA_FIRST_LINE..DISPLAY_DMA_END_LINE).contains(&self.line) {
                self.trigger_display_dma();
            }
            if self.line < VISIBLE_LINES { return Some(2); }
        }
        if self.dot == LINE_CYCLES {
            self.dot = 0;
            // 第 1006 拍收行后仍可能写显存，保留已取数的进度直到真正换行。
            if self.line < VISIBLE_LINES {
                self.backgrounds = BackgroundLine::default();
            }
            self.line = (self.line + 1) % FRAME_LINES;
            if self.line == DISPLAY_DMA_END_LINE && self.dma[3].control & 0xB800 == 0xB000 {
                self.dma[3].control &= !0x8000;
            }
            if self.matched() && self.display_irq & 0x20 != 0 { self.flags |= 4; }
            if self.line == VISIBLE_LINES {
                self.frame = self.frame.wrapping_add(1);
                if self.display_irq & 8 != 0 { self.flags |= 1; }
                return Some(1);
            }
        }
        None
    }
}

impl Bus {
    pub(crate) fn palette_access_cycles(&self, units: u16) -> u32 {
        if self.hw.line >= VISIBLE_LINES { return u32::from(units); }
        let display = self.hw.latched_display_control(self.display_control, 0x1F00);
        let mut dot = self.hw.dot + 1;
        for _ in 0..units {
            if (FIRST_PALETTE_FETCH..HBLANK_START).contains(&dot) {
                let phase = (dot - FIRST_PALETTE_FETCH) % 4;
                if matches!(phase, 0 | 2) {
                    let column = usize::from((dot - FIRST_PALETTE_FETCH) / 4);
                    if self.palette_fetches_pixel(self.hw.line.into(), column, phase == 2, display) {
                        dot += 1;
                    }
                }
            }
            dot += 1;
        }
        u32::from(dot - self.hw.dot - 1)
    }

    pub(crate) fn sprite_access_cycles(&self, units: u16, oam: bool) -> u32 {
        let mut sprites = self.hw.sprites;
        let mut dot = self.hw.dot;
        let mut line = self.hw.line;
        let mut cycles = 0;
        let mut available = 0;
        while available < units {
            cycles += 1;
            dot += 1;
            if dot == LINE_CYCLES {
                dot = 0;
                line = (line + 1) % FRAME_LINES;
            }
            if dot == SPRITE_START { sprites.start(line, self.display_control); }
            let (attributes, pixels) = sprites.step(self.display_control, &self.oam, self.mosaic, dot, None);
            available += u16::from(if oam { !attributes } else { !pixels });
        }
        cycles
    }

    pub(crate) fn tile_background_vram_cycles(&self, halfwords: u16, layers: u16, mixed: bool) -> u32 {
        if self.hw.line >= VISIBLE_LINES { return u32::from(halfwords); }
        let text_layers = if mixed { layers & 0x0300 } else { layers };
        let affine = mixed && layers & 0x0400 != 0;
        let mut dot = self.hw.dot + 1;
        for _ in 0..halfwords {
            // Mode 1 的普通背景占前两拍中的位置，仿射 BG2 取后两拍。
            while (affine && (FIRST_BG_FETCH_GROUP..HBLANK_START).contains(&dot) && dot % 4 >= 2)
                || self.text_background_fetches(dot, text_layers)
            {
                dot += 1;
            }
            dot += 1;
        }
        u32::from(dot - self.hw.dot - 1)
    }

    fn text_background_fetches(&self, dot: u16, layers: u16) -> bool {
        let bg = usize::from(dot % 4);
        layers & (0x0100 << bg) != 0
            && text_fetch_phase(dot, self.bg_scroll[bg * 2], self.bg_control[bg] & 0x80 != 0).is_some()
    }

    fn fetch_origin(&self, index: usize) -> [i32; 2] {
        let bg = &self.bg_affine[index];
        let y = usize::from(self.hw.line);
        if self.bg_sample_row(index + 2, y) == y { bg.origin } else { bg.mosaic_origin }
    }

    fn sync_affine_fetches(&mut self, index: usize, start: u16, end: u16) {
        // BG3 在 32、33 拍，BG2 在 34、35 拍，之后每四拍一列。
        let first = FIRST_BG_FETCH_GROUP + if index == 0 { 2 } else { 0 };
        if end < first { return; }
        let bg = index + 2;
        let origin = self.fetch_origin(index);
        let from = usize::from(start.saturating_sub(first) / 4);
        let until = (usize::from((end - first) / 4) + 1).min(crate::WIDTH);
        for x in from..until {
            let dot = first + 4 * x as u16;
            if start > dot { continue; }
            let address = if start == dot {
                let Some((column, addr)) = self.hw.backgrounds.affine_pending[index].take() else { continue; };
                if column != x { continue; }
                addr
            } else {
                self.affine_tile_address(bg, origin, x)
            };
            if end == dot {
                self.hw.backgrounds.affine_pending[index] = Some((x, address));
            } else {
                self.hw.backgrounds.indices[bg][x] = Some(address.map_or(0, |addr| self.vram[addr]));
            }
        }
    }

    // 在每次可能改变取数结果的写入之前和收行时，按拍补齐尚未处理的时隙。
    // 区间内显存、寄存器不变，各背景可以独立推进，无需每个 CPU 周期遍历四层。
    pub(crate) fn sync_background_fetches(&mut self) {
        let end = self.hw.dot;
        if self.hw.line >= VISIBLE_LINES || end > HBLANK_START { return; }
        let start = self.hw.backgrounds.through;
        if end <= start { return; }
        self.hw.backgrounds.through = end;
        let display = self.hw.latched_display_control(self.display_control, 0x0f00);
        let mode = display & 7;
        if display & 0x80 != 0 || display & 0x0f00 == 0 || mode > 5 { return; }
        if mode >= 3 {
            if display & 0x0400 == 0 { return; }
            // 第 35 + 4x 拍锁存原始颜色或调色板索引。只遍历本区间新取到的列。
            let completed = |dot: u16| usize::from(dot.saturating_sub(FIRST_BG_FETCH_GROUP - 1) / 4).min(crate::WIDTH);
            let origin = self.fetch_origin(0);
            for x in completed(start)..completed(end) {
                self.hw.backgrounds.bitmap[x] = Some(self.bitmap_sample(mode, origin, x));
            }
            return;
        }
        for index in 0..usize::from(mode) {
            if display & (0x400 << index) != 0 {
                self.sync_affine_fetches(index, start, end);
            }
        }
        let text_count = [4, 2, 0][usize::from(mode)];
        for bg in 0..text_count {
            if display & (0x100 << bg) == 0 { continue; }
            let scroll = self.bg_scroll[bg * 2];
            let depth8 = self.bg_control[bg] & 0x80 != 0;
            let first = start + 1 + (bg as u16 + 3 - start % 4) % 4;
            for dot in (first..=end).step_by(4) {
                let Some(phase) = text_fetch_phase(dot, scroll, depth8) else { continue; };
                if phase == 0 {
                    // 消隐边界的最后一次编号读取没有后续数据，也不影响可见像素。
                    if dot <= LAST_TEXT_TILE_START {
                        let x = usize::from(dot / 4 + scroll - 8);
                        let tile = self.text_tile(bg, self.hw.line.into(), x);
                        self.hw.backgrounds.tile[bg] = Some((dot, tile));
                    }
                    continue;
                }
                let Some((map_dot, tile)) = self.hw.backgrounds.tile[bg] else { continue; };
                if map_dot + phase * 4 != dot || tile.depth8 != depth8 { continue; }
                // 第一个图块可能在屏幕左侧开始。按半字锁存索引，调色板仍在合成时读取。
                let begin = i32::from(dot / 4) - 9;
                let count = if depth8 { 2 } else { 4 };
                let col = usize::from(phase - 1);
                let data = tile.halfword(&self.vram, col);
                for offset in 0..count {
                    let x = (begin + offset as i32) as usize;
                    if x < crate::WIDTH {
                        self.hw.backgrounds.indices[bg][x] = Some(tile.index(data, col + offset));
                    }
                }
            }
        }
    }

    /// 推进指定的整机时钟拍数，DMA 也在这些周期内占用总线。
    pub fn advance(&mut self, cycles: u32) -> Result<(), Fault> {
        for _ in 0..cycles {
            self.begin_dma_unit();
            // 内部 DMA 占用 CPU 的访存时隙，卡带总线仍可供预取使用。
            if !self.hw.dma_unit.as_ref().is_some_and(|unit| unit.uses_gamepak) {
                self.fill_gamepak(1);
            }
            self.tick_hardware();
            self.finish_dma_cycle()?;
        }
        Ok(())
    }

    // 一次 CPU 总线访问已开始时，等到访问边界再把总线交给 DMA。
    pub(crate) fn advance_cpu_access(&mut self, cycles: u32) {
        for _ in 0..cycles { self.tick_hardware(); }
    }

    fn tick_hardware(&mut self) {
        if let Some(trigger) = self.hw.tick() {
            if trigger == 2 {
                self.sync_background_fetches();
                self.capture_line(usize::from(self.hw.line));
            } else {
                self.reload_affine_origins();
            }
            self.hw.trigger_dma(trigger);
        }
        if self.hw.dot == SPRITE_START {
            self.hw.sprites.start(self.hw.line, self.display_control);
            if let Some(row) = self.hw.sprites.target_line {
                let line = &mut self.hw.sprite_lines[usize::from(row & 1)];
                *line = SpriteLine { row: Some(row), ..SpriteLine::default() };
            }
        }
        if self.display_control & 0x1000 != 0 && self.hw.dot % 2 == 0
            && self.hw.sprites.target_line.is_some()
            && (self.hw.sprites.index < 128 || self.hw.sprites.drawing.remaining != 0)
        {
            let row = self.hw.sprites.target_line.unwrap();
            let output = &mut self.hw.sprite_lines[usize::from(row & 1)];
            self.hw.sprites.step(self.display_control, &self.oam, self.mosaic, self.hw.dot,
                Some((&self.vram, output)));
        }
        if self.hw.dot == DISPLAY_LATCH_DOT && (self.hw.line < VISIBLE_LINES || self.hw.line >= 225) {
            if (self.hw.display_latch[0] ^ self.hw.display_latch[1]) & 0x1F80 != 0 {
                self.finish_pixels_before_video_write();
            }
            self.hw.display_latch.rotate_left(1);
            self.hw.display_latch[2] = self.display_control;
        }
    }

    pub(crate) fn dma_owns_bus(&self) -> bool {
        self.hw.dma_unit.is_some() || self.hw.ready_dma().is_some()
    }

    pub(crate) fn wait_for_dma(&mut self) -> Result<(), Fault> {
        while self.dma_owns_bus() { self.advance(1)?; }
        Ok(())
    }

    /// Signed mixer output in 10-bit DAC counts, before bias and clipping.
    pub fn sound_level(&self) -> [i16; 2] { self.hw.level() }

    /// 以 32,768 Hz 输出累积的左右声道采样。
    pub fn take_audio_samples(&mut self) -> Vec<[i16; 2]> {
        std::mem::take(&mut self.hw.samples)
    }

    /// 无 BIOS 时，将 VBlankIntrWait 近似为等待下一次可见区结束。
    pub(crate) fn wait_for_vblank(&mut self) -> Result<(), Fault> {
        let lines = (VISIBLE_LINES + FRAME_LINES - self.hw.line) % FRAME_LINES;
        let cycles = if lines == 0 { FRAME_LINES } else { lines };
        self.advance(u32::from(cycles) * u32::from(LINE_CYCLES) - u32::from(self.hw.dot))
    }

    fn begin_dma_unit(&mut self) {
        if self.hw.dma_unit.is_some() { return; }
        let Some(channel) = self.hw.ready_dma() else { return; };
        let d = self.hw.dma[channel];
        self.start_dma_access(channel, d.current_source, DmaPhase::Read);
    }

    fn start_dma_access(&mut self, channel: usize, addr: u32, phase: DmaPhase) {
        let d = self.hw.dma[channel];
        let uses_gamepak = matches!(addr >> 24, 8..=15);
        // 两端都访问卡带 ROM 时，读阶段已经开启了这笔传输的卡带总线访问。
        let sequential = d.sequential || (matches!(phase, DmaPhase::Write(_))
            && gamepak_rom(d.current_source) && gamepak_rom(addr));
        let mut cycles = self.access_cycles(addr, d.width(channel), sequential);
        if uses_gamepak {
            cycles += self.dma_gamepak_handoff();
        }
        self.hw.dma_last_access = true;
        self.hw.dma_unit = Some(DmaUnit { channel, cycles, phase, uses_gamepak });
    }

    fn finish_dma_cycle(&mut self) -> Result<(), Fault> {
        let Some(unit) = self.hw.dma_unit.as_mut() else { return Ok(()); };
        unit.cycles -= 1;
        if unit.cycles != 0 { return Ok(()); }
        let DmaUnit { channel, phase, .. } = self.hw.dma_unit.take().unwrap();
        let dma = self.hw.dma[channel];
        let width = dma.width(channel);
        match phase {
            DmaPhase::Read => {
                if let Some(value) = self.read_dma_source(channel, dma.current_source, width) {
                    self.hw.dma[channel].latch = value;
                }
                self.start_dma_access(channel, dma.current_dest, DmaPhase::Write(self.hw.dma[channel].latch));
            }
            DmaPhase::Write(value) => {
                self.hw.dma_bus_value = value;
                let dest = dma.current_dest;
                let eeprom = if channel == 3 && width == 2 && crate::Eeprom::addressed(dest, self.rom.len()) {
                    if let crate::CartridgeSave::Eeprom(eeprom) = &mut self.cartridge_save {
                        eeprom.write_bit(value as u16, dma.remaining, !dma.sequential, self.hw.clock);
                        true
                    } else { false }
                } else { false };
                #[cfg(any(test, feature = "iwram-write-log"))]
                let previous = self.write_log.as_mut().map(|log| std::mem::replace(&mut log.source, crate::WriteSource::Dma(channel as u8)));
                let result = if channel == 3 && (0x0E00_0000..0x1000_0000).contains(&dest)
                    && matches!(self.cartridge_save, crate::CartridgeSave::Sram(_))
                {
                    // SRAM 总线只写入最低字节，地址已按 DMA 传输宽度对齐。
                    self.write_byte(dest, value as u8)
                } else if eeprom || dest >= 0x0E00_0000 { Ok(()) }
                    else if width == 4 { self.write_word(dest, value) }
                    else { self.write_half(dest, (value >> ((dest & 2) * 8)) as u16) };
                #[cfg(any(test, feature = "iwram-write-log"))]
                if let (Some(log), Some(source)) = (&mut self.write_log, previous) { log.source = source; }
                match result {
                    Ok(()) | Err(Fault::Unmapped(_) | Fault::ReadOnly(_)) => {}
                    Err(fault) => return Err(fault),
                }
                if self.hw.dma_pending & (1 << channel) != 0 {
                    if dma.remaining == 1 {
                        // 最后一笔写入后，总线结束传输并交还给 CPU。
                        self.hw.dma_unit = Some(DmaUnit {
                            channel, cycles: DMA_FINISH_DELAY, phase: DmaPhase::Complete, uses_gamepak: false,
                        });
                    } else {
                        self.hw.finish_dma_unit(channel, width);
                    }
                }
            }
            DmaPhase::Complete => self.hw.finish_dma_unit(channel, width),
        }
        Ok(())
    }

    fn read_dma_source(&mut self, channel: usize, addr: u32, width: u32) -> Option<u32> {
        if channel == 3 && width == 2 && crate::Eeprom::addressed(addr, self.rom.len()) {
            if let crate::CartridgeSave::Eeprom(eeprom) = &mut self.cartridge_save {
                return Some(u32::from(eeprom.read_bit(self.hw.clock)) * 0x1_0001);
            }
        }
        if channel != 0 && (0x0E00_0000..0x1000_0000).contains(&addr)
            && matches!(self.cartridge_save, crate::CartridgeSave::Sram(_))
        {
            // SRAM 的单字节在 DMA 数据锁存器中重复，半字传输取其中一半。
            return Some(u32::from(self.cartridge_save.read_byte(addr, self.hw.clock())) * 0x0101_0101);
        }
        if !(0x0200_0000..0x0E00_0000).contains(&addr) { return None; }
        if width == 4 {
            self.read_word(addr).ok().or_else(|| gamepak_rom(addr).then(|| {
                u32::from(vacant_gamepak_halfword(addr))
                    | (u32::from(vacant_gamepak_halfword(addr + 2)) << 16)
            }))
        } else {
            self.read_half(addr).ok().or_else(|| gamepak_rom(addr).then(|| vacant_gamepak_halfword(addr)))
                .map(|half| u32::from(half) * 0x1_0001)
        }
    }
}

impl Hardware {
    pub(crate) fn clock(&self) -> u64 { self.clock }

    pub(crate) fn skip_boot_display(&mut self) {
        self.line = 0x7e;
        self.dot = HBLANK_START - 117;
    }

    pub(crate) fn take_dma_bus_access(&mut self) -> bool {
        std::mem::take(&mut self.dma_last_access)
    }

    fn trigger_dma(&mut self, trigger: u16) {
        for channel in 0..self.dma.len() {
            if self.dma[channel].control & 0xB000 == (0x8000 | (trigger << 12))
                && self.dma_pending & (1 << channel) == 0
            {
                self.queue_dma(channel);
            }
        }
    }

    fn trigger_sound_dma(&mut self, requests: u8) {
        for channel in 1..=2 {
            if self.dma_pending & (1 << channel) != 0 { continue; }
            if let Some(dest) = self.dma[channel].sound_destination(channel) {
                let bit = (dest - 0x0400_00A0) / 4;
                if requests & (1 << bit) != 0 {
                    self.dma[channel].remaining = 4;
                    self.queue_dma(channel);
                }
            }
        }
    }

    fn trigger_display_dma(&mut self) {
        if self.dma[3].control & 0xB800 == 0xB000 && self.dma_pending & (1 << 3) == 0 {
            self.queue_dma(3);
        }
    }

    fn queue_dma(&mut self, channel: usize) {
        let dma = &mut self.dma[channel];
        let mask = !(dma.width(channel) - 1);
        dma.current_source &= mask;
        dma.current_dest &= mask;
        dma.ready_at = self.clock.wrapping_add(DMA_START_DELAY);
        dma.sequential = false;
        self.dma_pending |= 1 << channel;
    }

    fn ready_dma(&self) -> Option<usize> {
        if self.dma_pending == 0 { return None; }
        self.dma.iter().enumerate().position(|(index, dma)| {
            self.dma_pending & (1 << index) != 0 && (self.clock.wrapping_sub(dma.ready_at) as i64) >= 0
        })
    }

    fn finish_dma_unit(&mut self, channel: usize, width: u32) {
        let dma = &mut self.dma[channel];
        let dest_mode = if dma.sound_destination(channel).is_some() { 2 } else { (dma.control >> 5) & 3 };
        // 卡带 ROM 的 DMA 连续读沿源地址递增，其他区域按源地址控制位推进。
        let source_mode = if gamepak_rom(dma.current_source) { 0 } else { (dma.control >> 7) & 3 };
        dma.current_source = dma_next_address(dma.current_source, width, source_mode);
        dma.current_dest = dma_next_address(dma.current_dest, width, dest_mode);
        dma.remaining -= 1;
        dma.sequential = true;
        if dma.remaining != 0 { return; }
        self.dma_pending &= !(1 << channel);
        if dma.control & 0x4000 != 0 { self.flags |= 1 << (8 + channel); }
        if dma.control & 0x3000 == 0 || dma.control & 0x0200 == 0 {
            dma.control &= !0x8000;
        } else {
            dma.remaining = dma_count(dma.count, channel);
            if dest_mode == 3 { dma.current_dest = dma.dest; }
        }
    }
}

fn dma_count(count: u16, channel: usize) -> u32 {
    if count != 0 { u32::from(count) } else if channel == 3 { 0x1_0000 } else { 0x4000 }
}

fn dma_next_address(addr: u32, width: u32, mode: u16) -> u32 {
    match mode {
        1 => addr.wrapping_sub(width),
        2 => addr,
        _ => addr.wrapping_add(width),
    }
}
