use crate::{Bus, Fault};

// 只记录 HLE 等待服务发起的休眠。普通 HALTCNT 写入和外部 BIOS 不经过这里。
#[derive(Clone, Copy)]
pub(crate) enum BiosWake {
    Sleeping,
    InIrq { resume: u32, fetch_extra: u64 },
    Replaying { start: u64 },
}

impl Bus {
    pub(crate) fn finish_bios_wake(&mut self, pc: u32, next: u32) -> Result<(), Fault> {
        match self.bios_wake {
            Some(BiosWake::InIrq { resume, fetch_extra })
                if pc == crate::builtin_bios::IRQ_RETURN && next == resume => {
                // IntrWait 回到调用处重跑 SWI。异常前丢弃的取指在 BIOS 内只占一拍。
                let start = self.hw.clock().wrapping_sub(fetch_extra);
                self.bios_wake = Some(BiosWake::Replaying { start });
            }
            Some(BiosWake::Replaying { start }) if self.bios_wait.is_none() => {
                // 对照 Cult-of-GBA 的成功唤醒路径，复查标志和出栈共 22 拍。
                // 扣除两种入口已经执行的分派、访存和重填，不计入 IRQ 回调的耗时。
                let budget = u64::from(22 + SWI_LEAVE + 2);
                let elapsed = self.hw.clock().wrapping_sub(start);
                self.bios_wake = None;
                self.advance(budget.saturating_sub(elapsed) as u32)?;
            }
            _ => {}
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub(crate) struct IntrWait {
    mask: u16,
    irq_masked: bool,
    saved_ip: u32,
}

#[derive(Clone, Copy)]
pub(crate) struct Pipeline {
    pub pc: u32,
    pub width: u32,
    pub words: [Option<u32>; 2],
    pub next_fetch_sequential: bool,
}

#[derive(Default)]
pub(crate) struct GamePakPrefetch {
    next: u32,
    ready: u32,
    partial: u32,
    interrupted: bool,
}

impl GamePakPrefetch {
    pub(crate) fn apply_waitcnt_change(&mut self, changed: u16) {
        let rom_wait_changed = |address: u32| {
            if !gamepak_rom(address) { return false; }
            let region = (address >> 25) - 4;
            changed & (7 << (2 + region * 3)) != 0
        };
        // 存档等待和其他 ROM 区的等待设置不会影响当前预取。
        if changed & 0x4000 != 0 || rom_wait_changed(self.next)
            || rom_wait_changed(self.next + self.ready * 2)
        {
            *self = Self::default();
        }
    }
}

pub(crate) fn gamepak_rom(addr: u32) -> bool {
    matches!(addr >> 24, 0x08..=0x0D)
}

fn save_bus(addr: u32) -> bool {
    matches!(addr >> 24, 0x0E | 0x0F)
}

pub(crate) fn vacant_gamepak_halfword(addr: u32) -> u16 {
    (addr >> 1) as u16
}

impl Bus {
    fn stop_gamepak_prefetch(&mut self) -> u32 {
        let queue = std::mem::take(&mut self.gamepak_prefetch);
        self.gamepak_prefetch.interrupted = true;
        let address = queue.next + queue.ready * 2;
        // An in-flight halfword on its final cycle completes before the bus changes owner.
        u32::from(queue.partial != 0 && queue.partial + 1 == self.access_cycles(address, 2, true))
    }

    pub(crate) fn dma_gamepak_handoff(&mut self) -> u32 {
        let queue = std::mem::take(&mut self.gamepak_prefetch);
        let address = queue.next + queue.ready * 2;
        if queue.ready == 8 || !gamepak_rom(address) { return 0; }
        // DMA samples the prefetch one clock into its address phase. If that
        // leaves the final halfword beat pending, the cartridge grants DMA
        // on the following clock.
        u32::from(queue.partial + 2 == self.access_cycles(address, 2, true))
    }

    pub(crate) fn access_cycles(&self, addr: u32, width: u32, sequential: bool) -> u32 {
        let wait = u32::from(self.hw.waitcnt);
        match addr >> 24 {
            2 => if width == 4 { 6 } else { 3 },
            5 => self.palette_access_cycles(if width == 4 { 2 } else { 1 }),
            6 => {
                let halfwords = if width == 4 { 2 } else { 1 };
                let video = self.display_control;
                let offset = addr & 0x1_FFFF;
                let obj_start = if (3..=5).contains(&(video & 7)) { 0x1_4000 } else { 0x1_0000 };
                if offset >= obj_start && video & 0x1000 != 0 {
                    return self.sprite_access_cycles(halfwords, false);
                }
                let video = self.hw.latched_display_control(video, 0x0F00);
                if video & 0x0080 != 0 {
                    return u32::from(halfwords);
                }
                let fetch_slots = match video & 7 {
                    0 | 1 if offset < 0x1_0000 => {
                        let layers = video & if video & 7 == 0 { 0x0F00 } else { 0x0700 };
                        if layers == 0 { return u32::from(halfwords); }
                        return self.tile_background_vram_cycles(halfwords, layers, video & 7 == 1);
                    }
                    2 if offset < 0x1_0000 => {
                        // BG3 取前两拍，BG2 取后两拍。
                        let bg2 = if video & 0x0400 != 0 { 0b1100 } else { 0 };
                        let bg3 = if video & 0x0800 != 0 { 0b0011 } else { 0 };
                        bg2 | bg3
                    }
                    3..=5 if offset < 0x1_4000 && video & 0x0400 != 0 => 0b1000,
                    _ => 0,
                };
                if fetch_slots == 0 {
                    u32::from(halfwords)
                } else {
                    self.hw.background_vram_cycles(halfwords, fetch_slots)
                }
            }
            7 if self.display_control & 0x1000 != 0 => self.sprite_access_cycles(1, true),
            0x08..=0x0D => {
                let region = (addr >> 25) - 4;
                let first = [5, 4, 3, 9][((wait >> (2 + region * 3)) & 3) as usize];
                let second = if wait & (1 << (4 + region * 3)) != 0 { 2 }
                    else { [3, 5, 9][region as usize] };
                let cost = if sequential && addr & 0x1_FFFF != 0 { second } else { first };
                cost + if width == 4 { second } else { 0 }
            }
            0x0E | 0x0F => [5, 4, 3, 9][(wait & 3) as usize],
            _ => 1,
        }
    }

    pub(crate) fn fill_gamepak(&mut self, mut cycles: u32) {
        if self.hw.waitcnt & 0x4000 == 0 || !gamepak_rom(self.gamepak_prefetch.next) {
            return;
        }
        while cycles != 0 && self.gamepak_prefetch.ready < 8 {
            let queue = &self.gamepak_prefetch;
            let addr = queue.next + queue.ready * 2;
            if !gamepak_rom(addr) { break; }
            let remaining = self.access_cycles(addr, 2, true) - queue.partial;
            let spent = remaining.min(cycles);
            cycles -= spent;
            self.gamepak_prefetch.partial += spent;
            if spent == remaining {
                self.gamepak_prefetch.partial = 0;
                self.gamepak_prefetch.ready += 1;
            }
        }
    }

    pub(crate) fn clock_fetch(&mut self, addr: u32, width: u32, sequential: bool) -> Result<Option<u32>, Fault> {
        self.wait_for_dma()?;
        let after_dma = self.hw.take_dma_bus_access();
        let cost = if gamepak_rom(addr) && self.hw.waitcnt & 0x4000 != 0 {
            let buffered = addr == self.gamepak_prefetch.next;
            let sequential = buffered || (sequential && !after_dma && !self.gamepak_prefetch.interrupted);
            if !buffered {
                self.gamepak_prefetch = GamePakPrefetch { next: addr, ..Default::default() };
            }
            let mut cost = 0;
            for offset in (0..width).step_by(2) {
                if self.gamepak_prefetch.ready == 0 {
                    cost += self.access_cycles(addr + offset, 2, sequential || offset != 0)
                        - self.gamepak_prefetch.partial;
                    self.gamepak_prefetch.partial = 0;
                } else {
                    self.gamepak_prefetch.ready -= 1;
                }
                self.gamepak_prefetch.next = self.gamepak_prefetch.next.wrapping_add(2);
            }
            // CPU 从缓冲取指的这一拍，卡带总线仍可继续预读下一个半字。
            if cost == 0 { self.fill_gamepak(1); }
            cost.max(1)
        } else {
            self.gamepak_prefetch = GamePakPrefetch::default();
            self.access_cycles(addr, width, sequential && !after_dma)
        };
        self.advance_cpu_access(cost);
        Ok(self.sample_opcode(addr, width))
    }

    pub(crate) fn clock_irq_fetch(&mut self, addr: u32, width: u32, sequential: bool) -> Result<(), Fault> {
        // 片内数据访问期间，卡带预取仍可继续。丢弃的取指也能消费它。
        let prefetch_continues = self.hw.waitcnt & 0x4000 != 0 && self.gamepak_prefetch.next == addr;
        self.clock_fetch(addr, width, sequential || prefetch_continues)?;
        Ok(())
    }

    fn sample_opcode(&mut self, addr: u32, width: u32) -> Option<u32> {
        // Without a BIOS, dispatch all IRQs through the cartridge's ARM handler.
        if self.bios.is_none() && width == 4 {
            let opcode = crate::builtin_bios::irq_word(addr);
            if let Some(word) = opcode {
                self.bios_latch = word;
                return opcode;
            }
        }
        let word = if width == 2 { self.fetch_thumb(addr).ok().map(u32::from) }
            else { self.read_word(addr).ok() };
        if addr < 0x4000 && word.is_some() {
            self.bios_latch = self.read_word(addr & !3).unwrap_or(self.bios_latch);
        }
        word
    }

    // 直启卡带和宿主设置 PC 时，从已预取两条指令的状态开始。
    pub(crate) fn seed_pipeline(&mut self, pc: u32, width: u32) -> Pipeline {
        self.gamepak_prefetch = GamePakPrefetch::default();
        let first = self.sample_opcode(pc, width);
        let second = self.sample_opcode(pc.wrapping_add(width), width);
        Pipeline { pc, width, words: [first, second], next_fetch_sequential: true }
    }

    pub(crate) fn refill_pipeline(&mut self, pc: u32, width: u32) -> Result<Pipeline, Fault> {
        // 跳转重新取指，即使目标地址碰巧等于旧预取地址，也重新开始。
        self.gamepak_prefetch = GamePakPrefetch::default();
        let first = self.clock_fetch(pc, width, false)?;
        let second = self.clock_fetch(pc.wrapping_add(width), width, true)?;
        Ok(Pipeline { pc, width, words: [first, second], next_fetch_sequential: true })
    }
}

// 指令解释器的访存入口。宿主的 Bus 读写没有 CPU 等待周期和开放总线副作用。
pub(crate) struct CpuBus<'a> {
    bus: &'a mut Bus,
    pc: u32,
    width: u32,
    decoded: Option<u32>,
    fetched: Option<u32>,
    fetch_pending: bool,
    previous_data: Option<(u32, bool)>,
    read_data: bool,
    data_after_dma: bool,
    jumped: bool,
    swi_target: Option<u32>,
}

impl<'a> CpuBus<'a> {
    pub fn new(bus: &'a mut Bus, pc: u32, width: u32, decoded: Option<u32>) -> Self {
        Self { bus, pc, width, decoded, fetched: None, fetch_pending: true,
            previous_data: None, read_data: false, data_after_dma: false, jumped: false, swi_target: None }
    }

    pub fn uses_builtin_bios(&self) -> bool { self.bus.builtin_bios }

    pub fn has_bios(&self) -> bool { self.bus.bios.is_some() }

    pub fn jump(&mut self, target: u32) -> u32 {
        self.jumped = true;
        target
    }

    fn fetch(&mut self, sequential: bool) -> Result<(), Fault> {
        if self.fetch_pending {
            self.fetched = self.bus.clock_fetch(self.pc.wrapping_add(2 * self.width), self.width, sequential)?;
            self.fetch_pending = false;
        }
        Ok(())
    }

    pub fn idle(&mut self, cycles: u32) -> Result<(), Fault> {
        self.fetch(self.internal_fetch_is_sequential())?;
        // 内部周期不占用访存总线，DMA 可在同一拍推进。
        self.bus.advance(cycles)
    }

    fn internal_fetch_is_sequential(&self) -> bool {
        !gamepak_rom(self.pc) || self.jumped || self.bus.hw.waitcnt & 0x4000 != 0
    }

    pub fn swi_next_pc(&self) -> u32 {
        self.swi_target.unwrap_or(self.pc.wrapping_add(self.width))
    }

    pub fn biosless_swi(&mut self, service: u8, cpu: &mut crate::Cpu) -> Result<bool, Fault> {
        #[cfg(any(test, feature = "iwram-write-log"))]
        if let Some(log) = &mut self.bus.write_log { log.source = WriteSource::Swi(service); }
        // 直启路径省略了 ARM 向量和分派跳转。补两次流水线重填及取指，
        // 连同调用处的服务号读取，共用实际 WAITCNT 和返回地址的取指开销。
        // 内置镜像已经执行过这几步。
        let timed = matches!(service, 6..=9 | 0x0c);
        if timed {
            if !self.uses_builtin_bios() {
                self.fetch(true)?;
                self.bus.gamepak_prefetch = GamePakPrefetch::default();
                self.bus.advance(6)?;
                self.read_byte(self.pc.wrapping_add(self.width - 2))?;
                self.jumped = true;
            }
            self.idle(SWI_ENTER)?;
        }
        let args = &mut cpu.regs;
        self.bus.bios_latch = if service == 0 { 0xe129_f000 } else { 0xe3a0_2004 };
        match service {
            0 => {
                let target = if self.bus.iwram[0x7ffa] == 0 { crate::ROM_START } else { crate::RAM_START };
                self.bus.iwram[0x7e00..].fill(0);
                #[cfg(any(test, feature = "iwram-write-log"))]
                self.bus.log_reset_bytes(0x7e00..0x8000);
                self.bus.bios_wait = None;
                cpu.apply_cpsr(0x1f);
                cpu.regs[..13].fill(0);
                cpu.regs[13] = 0x0300_7f00;
                cpu.regs[14] = target;
                cpu.sp_lr[2] = [0x0300_7fa0, 0];
                cpu.sp_lr[3] = [0x0300_7fe0, 0];
                cpu.spsr[2..=3].fill(0);
                self.swi_target = Some(self.jump(target));
            }
            1 => self.register_ram_reset(args[0]),
            2 | 3 => {
                self.fetch(true)?;
                if service == 2 { self.bus.bios_wake = Some(BiosWake::Sleeping); }
                self.bus.hw.set_power(if service == 2 { 0 } else { 0x80 });
            }
            4 | 5 => {
                let wait = self.bus.bios_wait.unwrap_or(IntrWait {
                    mask: if service == 5 { 1 } else { args[1] as u16 },
                    irq_masked: cpu.irq_masked,
                    saved_ip: args[12],
                });
                let mask = wait.mask;
                let first = self.bus.bios_wait.is_none();
                self.write_half(0x0400_0208, 1)?;
                let flags = self.read_half(0x0300_7ff8)?;
                self.write_half(0x0300_7ff8, flags & !mask)?;
                if flags & mask == 0 || (first && (service == 5 || args[0] != 0)) {
                    if first {
                        let sp = args[13];
                        // swiBase saves System LR, then dispatches with movne lr, pc.
                        self.write_word(sp.wrapping_sub(8), args[2])?;
                        self.write_word(sp.wrapping_sub(4), args[14])?;
                        self.write_word(sp.wrapping_sub(20), args[2])?;
                        self.write_word(sp.wrapping_sub(16), args[3])?;
                        self.write_word(sp.wrapping_sub(12), 0x0000_00a4)?;
                        args[13] = sp.wrapping_sub(20);
                    }
                    args[12] = 0x0400_0000;
                    cpu.irq_masked = false;
                    self.bus.bios_wait = Some(wait);
                    self.bus.bios_wake = Some(BiosWake::Sleeping);
                    self.bus.hw.set_power(0);
                    self.swi_target = Some(self.jump(self.pc));
                } else {
                    if !first {
                        args[13] = args[13].wrapping_add(20);
                    }
                    args[12] = wait.saved_ip;
                    cpu.irq_masked = wait.irq_masked;
                    self.bus.bios_wait = None;
                }
            }
            6 | 7 => {
                let reverse = usize::from(service == 7);
                let numerator = args[reverse] as i32;
                let divisor = args[1 - reverse] as i32;
                if divisor == 0 && numerator.unsigned_abs() > 1 {
                    // The BIOS divisor-normalization loop keeps shifting zero.
                    self.swi_target = Some(self.jump(self.pc));
                } else {
                    let (q, r) = if divisor == 0 {
                        (if numerator < 0 { -1 } else { 1 }, numerator)
                    } else {
                        (numerator.wrapping_div(divisor), numerator.wrapping_rem(divisor))
                    };
                    args[0] = q as u32;
                    args[1] = r as u32;
                    args[3] = q.unsigned_abs();
                    let cycles = division_cycles(numerator.unsigned_abs(), divisor.unsigned_abs());
                    self.idle(cycles + if service == 7 { 3 } else { 0 })?;
                }
            }
            8 => self.idle(bios_sqrt(args))?,
            9 => self.idle(bios_atan(args[0] as i32, args))?,
            10 => bios_atan2(args),
            0x0D => {
                args[0] = 0xBAAE_187F;
                args[1] = 1;
                args[3] = 0x4000;
            }
            14 | 15 => self.affine_set(service == 14, args)?,
            16 => self.bit_unpack(args)?,
            0x0B | 0x0C => {
                let (mut src, mut dst, mode) = (args[0], args[1], args[2]);
                let count = mode & 0x001f_ffff;
                let fill = mode & (1 << 24) != 0;
                let fast = service == 0x0C;
                let word = fast || mode & (1 << 26) != 0;
                let width = if word { 4 } else { 2 };
                // GBATEK「BIOS Memory Copy」：源区间触及 BIOS 时不传输。
                if count == 0 || src & 0x0e00_0000 == 0
                    || src.wrapping_add(count * width) & 0x0e00_0000 == 0
                {
                    if fast {
                        let reject = if count == 0 { 37 } else { 39 };
                        self.idle(reject + SWI_LEAVE)?;
                    }
                    return Ok(true);
                }
                if fast {
                    // GBATEK「BIOS Memory Copy / CpuFastSet」：整块先读后写；填充只做一次 LDR。
                    let mut block = [0; 8];
                    // 保存工作寄存器并计算范围。填充分支只读一次源字。
                    self.idle(if fill { 27 } else { 29 })?;
                    if fill {
                        block.fill(self.load_word(src)?);
                        self.idle(9)?;
                    }
                    for _ in 0..count.div_ceil(8) {
                        self.idle(1)?;
                        if !fill {
                            for slot in &mut block {
                                *slot = self.read_word(src)?;
                                src = src.wrapping_add(4);
                            }
                        }
                        // 访存等待由读写本身计入，此处补加载内部周期和指令取指。
                        self.idle(if fill { 1 } else { 3 })?;
                        for value in block {
                            self.write_word(dst, value)?;
                            dst = dst.wrapping_add(4);
                        }
                        self.idle(3)?;
                    }
                    self.idle(if fill { 19 } else { 17 })?;
                } else {
                    // GBATEK「BIOS Memory Copy / CpuSet」：字走 LDM/STM，半字走 LDRH/STRH。
                    let mut value = 0;
                    for index in 0..count {
                        if !fill || index == 0 {
                            value = if word { self.read_word(src)? } else { self.load_half(src)? };
                            if !fill { src = src.wrapping_add(width); }
                        }
                        if word { self.write_word(dst, value)?; }
                        else { self.write_half(dst, value as u16)?; }
                        dst = dst.wrapping_add(width);
                    }
                }
                args[0] = src;
                args[1] = dst;
            }
            0x11..=0x18 => self.bios_decompress(service, args)?,
            0x1f => {
                // Q0.32 pitch factors for keys 168..179, halved per octave below.
                const PITCH: [u32; 12] = [
                    0x80000000, 0x879c7c97, 0x8facd61e, 0x9837f052,
                    0xa14517cc, 0xaadc0848, 0xb504f334, 0xbfc886bb,
                    0xcb2ff52a, 0xd744fccb, 0xe411f03a, 0xf1a1bf39,
                ];
                let pitch = |key: u32| PITCH[(key % 12) as usize] >> (14 - key / 12);
                let key = args[1] & 0xff;
                let (key, fine) = if key > 178 { (178, 255) } else { (key, args[2] & 0xff) };
                let base = pitch(key);
                let delta = u64::from(pitch(key + 1) - base);
                let factor = u64::from(base) + ((delta * u64::from(fine)) >> 8);
                let freq = self.load_word(args[0].wrapping_add(4))?;
                args[0] = ((u64::from(freq) * factor) >> 32) as u32;
            }
            _ => return Ok(false),
        }
        if timed { self.idle(SWI_LEAVE)?; }
        Ok(true)
    }

    fn register_ram_reset(&mut self, mask: u32) {
        let bus = &mut self.bus;
        let io = 0x0400_0000;
        bus.io_write(io, 0x80);
        // Without bit 5 the BIOS skips its block fill; two later stores
        // then land at 0x114 (unused) and the low byte of SIODATA32.
        if mask & 32 == 0 { let _ = bus.write_byte(io + 0x120, 7); }
        if mask & 1 != 0 { bus.ram.fill(0); }
        if mask & 2 != 0 {
            bus.iwram[..0x7e00].fill(0);
            #[cfg(any(test, feature = "iwram-write-log"))]
            bus.log_reset_bytes(0..0x7e00);
        }
        if mask & 4 != 0 { bus.palette.fill(0); }
        if mask & 8 != 0 { bus.vram.fill(0); }
        if mask & 16 != 0 { bus.oam.fill(0); }
        if mask & 32 != 0 {
            for addr in (0x110..0x130).chain(0x140..0x160).step_by(2) {
                bus.io_write(io + addr, 0);
            }
            bus.io_write(io + 0x134, 0x8000);
            bus.io_write(io + 0x140, 7); // acknowledge JOYCNT flags
        }
        if mask & 64 != 0 {
            bus.io_write(io + 0x84, 0);
            bus.io_write(io + 0x84, 0x80);
            bus.io_write(io + 0x82, 0x880e);
            for bank in [0, 0x40] {
                bus.io_write(io + 0x70, bank);
                for addr in (0x90..0xa0).step_by(2) { bus.io_write(io + addr, 0); }
            }
            let bias = bus.io_read(io + 0x88).unwrap_or(0) & 0x03ff;
            bus.io_write(io + 0x88, bias);
            bus.io_write(io + 0x84, 0);
        }
        if mask & 128 != 0 {
            for addr in (4..0x60).chain(0xb0..0x110).step_by(2) {
                bus.io_write(io + addr, 0);
            }
            for addr in [0x20, 0x26, 0x30, 0x36] { bus.io_write(io + addr, 0x100); }
            for addr in [0x132, 0x200, 0x204, 0x208] { bus.io_write(io + addr, 0); }
            bus.io_write(io + 0x202, 0xffff);
        }
    }

    fn affine_set(&mut self, bg: bool, args: &[u32]) -> Result<(), Fault> {
        let (mut src, mut dst) = (args[0], args[1]);
        let stride = if bg { 2 } else { args[3] };
        for _ in 0..args[2] as i32 {
            let scale = src.wrapping_add(if bg { 12 } else { 0 });
            let sx = self.read_half(scale)? as i16 as i32;
            let sy = self.read_half(scale.wrapping_add(2))? as i16 as i32;
            let angle = (self.read_half(scale.wrapping_add(4))? >> 8) as u8;
            let sin = bios_sine(angle);
            let cos = bios_sine(angle.wrapping_add(64));
            let matrix = [sx * cos >> 14, -(sx * sin >> 14), sy * sin >> 14, sy * cos >> 14];
            let origin = if bg {
                let tx = self.read_word(src)?;
                let ty = self.read_word(src.wrapping_add(4))?;
                let x = self.read_half(src.wrapping_add(8))? as i16 as i32;
                let y = self.read_half(src.wrapping_add(10))? as i16 as i32;
                let start = |t: u32, a: i32, b: i32|
                    t.wrapping_sub(a.wrapping_mul(x) as u32).wrapping_sub(b.wrapping_mul(y) as u32);
                Some([start(tx, matrix[0], matrix[1]), start(ty, matrix[2], matrix[3])])
            } else { None };
            for value in matrix {
                self.write_half(dst, value as u16)?;
                dst = dst.wrapping_add(stride);
            }
            if let Some(origin) = origin {
                for value in origin {
                    self.write_word(dst, value)?;
                    dst = dst.wrapping_add(4);
                }
            }
            src = src.wrapping_add(if bg { 20 } else { 8 });
        }
        Ok(())
    }

    fn bit_unpack(&mut self, args: &[u32]) -> Result<(), Fault> {
        let (mut src, mut dst, info) = (args[0], args[1], args[2]);
        let count = self.read_half(info)?;
        if count == 0 || src & 0x0e00_0000 == 0
            || src.wrapping_add(u32::from(count)) & 0x0e00_0000 == 0
        {
            return Ok(());
        }
        let from = self.read_byte(info.wrapping_add(2))?;
        let to = self.read_byte(info.wrapping_add(3))?;
        let offset = self.read_word(info.wrapping_add(4))?;
        if !matches!(from, 1|2|4|8) || !matches!(to, 1|2|4|8|16|32) {
            return Err(Fault::Unsupported(if self.width == 2 { 0xdf10 } else { 0xef10_0000 }));
        }
        let (mut word, mut bits) = (0, 0);
        for _ in 0..count {
            let byte = u32::from(self.next_byte(&mut src)?);
            for shift in (0..8).step_by(from as usize) {
                let mut unit = (byte >> shift) & ((1 << from) - 1);
                if unit != 0 || offset >> 31 != 0 { unit += offset & 0x7fff_ffff; }
                word |= unit << bits;
                bits += to;
                if bits == 32 {
                    self.write_word(dst, word)?;
                    dst = dst.wrapping_add(4);
                    word = 0;
                    bits = 0;
                }
            }
        }
        Ok(())
    }

    fn next_byte(&mut self, address: &mut u32) -> Result<u8, Fault> {
        let value = self.read_byte(*address)?;
        *address = address.wrapping_add(1);
        Ok(value)
    }

    fn bios_decompress(&mut self, service: u8, args: &mut [u32]) -> Result<(), Fault> {
        let header = self.read_word(args[0])?;
        let mut src = args[0].wrapping_add(4);
        let mut dst = args[1];
        let mut remaining = header >> 8;
        let halfwords = matches!(service, 0x12 | 0x15 | 0x17);
        let mut low = 0;
        let mut emit = |bus: &mut Self, addr: &mut u32, value: u8| -> Result<(), Fault> {
            if !halfwords { bus.write_byte(*addr, value)?; }
            else if *addr & 1 == 0 { low = value; }
            else { bus.write_half(*addr & !1, u16::from_le_bytes([low, value]))?; }
            *addr = addr.wrapping_add(1);
            Ok(())
        };
        match service {
            0x11 | 0x12 => while remaining != 0 {
                let flags = self.next_byte(&mut src)?;
                for bit in (0..8).rev() {
                    if remaining == 0 { break; }
                    if flags & (1 << bit) == 0 {
                        let value = self.next_byte(&mut src)?;
                        emit(self, &mut dst, value)?;
                        remaining -= 1;
                    } else {
                        let first = u32::from(self.next_byte(&mut src)?);
                        let second = u32::from(self.next_byte(&mut src)?);
                        let distance = ((first & 15) << 8 | second) + 1;
                        let count = ((first >> 4) + 3).min(remaining);
                        for _ in 0..count {
                            let addr = dst.wrapping_sub(distance);
                            let value = if halfwords {
                                (self.read_half(addr & !1)? >> ((addr & 1) * 8)) as u8
                            } else { self.read_byte(addr)? };
                            emit(self, &mut dst, value)?;
                        }
                        remaining -= count;
                    }
                }
            },
            0x13 => self.bios_huffman(header, &mut src, &mut dst)?,
            0x14 | 0x15 => while remaining != 0 {
                let control = self.next_byte(&mut src)?;
                let repeat = control & 0x80 != 0;
                let count = (u32::from(control & 127) + if repeat { 3 } else { 1 }).min(remaining);
                let mut value = self.next_byte(&mut src)?;
                for index in 0..count {
                    if !repeat && index != 0 { value = self.next_byte(&mut src)?; }
                    emit(self, &mut dst, value)?;
                }
                remaining -= count;
            },
            0x16 | 0x17 => {
                let mut value = 0u8;
                let count = if halfwords { remaining.next_multiple_of(2) } else { remaining };
                for _ in 0..count {
                    value = value.wrapping_add(self.next_byte(&mut src)?);
                    emit(self, &mut dst, value)?;
                }
            }
            0x18 => {
                let mut value = 0u16;
                for _ in 0..remaining.div_ceil(2) {
                    value = value.wrapping_add(self.read_half(src)?);
                    self.write_half(dst, value)?;
                    src = src.wrapping_add(2);
                    dst = dst.wrapping_add(2);
                }
            }
            _ => unreachable!(),
        }
        args[..2].copy_from_slice(&[src, dst]);
        Ok(())
    }

    fn bios_huffman(&mut self, header: u32, src: &mut u32, dst: &mut u32) -> Result<(), Fault> {
        let width = header & 15;
        if !matches!(width, 4 | 8) { return Err(Fault::Unsupported(header)); }
        let tree = *src;
        let tree_bytes = 2 * (1 + u32::from(self.read_byte(tree)?));
        *src = tree.wrapping_add(tree_bytes);
        let mut bits = 0u32;
        let mut available = 0;
        for _ in 0..(header >> 8).div_ceil(4) {
            let mut word = 0;
            for shift in (0..32).step_by(width as usize) {
                let mut node = 1;
                loop {
                    if available == 0 {
                        bits = self.read_word(*src)?;
                        *src = src.wrapping_add(4);
                        available = 32;
                    }
                    let branch = bits >> 31;
                    bits <<= 1;
                    available -= 1;
                    let descriptor = self.read_byte(tree.wrapping_add(node))?;
                    node = (node & !1) + 2 * (1 + u32::from(descriptor & 63)) + branch;
                    if node >= tree_bytes { return Err(Fault::Unsupported(header)); }
                    if descriptor & (0x80 >> branch) != 0 {
                        let symbol = u32::from(self.read_byte(tree.wrapping_add(node))?);
                        word |= (symbol & ((1 << width) - 1)) << shift;
                        break;
                    }
                }
            }
            self.write_word(*dst, word)?;
            *dst = dst.wrapping_add(4);
        }
        Ok(())
    }

    pub fn finish(mut self, next: u32, width: u32) -> Result<Pipeline, Fault> {
        self.fetch(true)?;
        if self.read_data { self.idle(1)?; }
        if self.jumped || width != self.width || next != self.pc.wrapping_add(width) {
            if self.pc == crate::builtin_bios::IRQ_RETURN && self.bus.bios_wait.is_none() {
                if let Some(BiosWake::InIrq { resume, fetch_extra }) = self.bus.bios_wake {
                    if resume == next {
                        // Halt 从 IRQ 回到 BIOS 再返回调用者。先计现场恢复，再重填调用处，
                        // 否则恢复期间会提前预取卡带。扣除异常前额外的取指等待。
                        self.bus.bios_wake = None;
                        let budget = u64::from(HALT_LEAVE + 2);
                        self.bus.advance(budget.saturating_sub(fetch_extra) as u32)?;
                    }
                }
            }
            self.bus.refill_pipeline(next, width)
        } else {
            Ok(Pipeline {
                pc: next,
                width,
                words: [self.decoded, self.fetched],
                next_fetch_sequential: self.previous_data.is_none(),
            })
        }
    }

    fn data_cycle(&mut self, addr: u32, width: u32, write: bool) -> Result<(), Fault> {
        let external = matches!(addr >> 24, 8..=15);
        let prefetch = gamepak_rom(self.pc) && self.bus.hw.waitcnt & 0x4000 != 0;
        let sequential_code = if prefetch { !external } else { !write && self.internal_fetch_is_sequential() };
        self.fetch(sequential_code)?;
        self.bus.wait_for_dma()?;
        let after_dma = self.bus.hw.take_dma_bus_access();
        // DMA can take the bus between the instruction fetch and its data access.
        self.data_after_dma = after_dma;
        let sequential = !after_dma && self.previous_data == Some((addr, write)) && addr & 0x00FF_FFFF != 0;
        self.previous_data = Some((addr.wrapping_add(width), write));
        self.read_data |= !write;
        let mut cycles = self.bus.access_cycles(addr, width, sequential);
        if external {
            cycles += self.bus.stop_gamepak_prefetch();
        } else {
            self.bus.fill_gamepak(cycles);
        }
        // 读值在最后一拍外设更新之前锁存。
        self.bus.advance_cpu_access(cycles - u32::from(!write));
        Ok(())
    }

    fn open_bus(&self, addr: u32) -> u32 {
        if addr < 0x4000 && self.pc >= 0x4000 {
            return self.bus.bios_latch;
        }
        if self.data_after_dma { return self.bus.hw.dma_bus_value; }
        let fetched = self.fetched.unwrap_or(0);
        if self.width == 4 { return fetched; }
        let decoded = self.decoded.unwrap_or(fetched);
        match self.pc >> 24 {
            0 | 7 if self.pc & 2 == 0 => {
                let high = u32::from(self.bus.fetch_thumb(self.pc.wrapping_add(6)).unwrap_or(0));
                (high << 16) | fetched
            }
            0 | 7 => (fetched << 16) | decoded,
            3 if self.pc & 2 == 0 => (decoded << 16) | fetched,
            3 => (fetched << 16) | decoded,
            _ => fetched | (fetched << 16),
        }
    }

    fn protected_bios(&self, addr: u32) -> bool {
        addr < 0x4000 && self.pc >= 0x4000
    }

    pub fn read_byte(&mut self, addr: u32) -> Result<u8, Fault> {
        self.data_cycle(addr, 1, false)?;
        let value = self.sample_byte(addr);
        self.bus.advance_cpu_access(1);
        Ok(value)
    }

    fn sample_byte(&self, addr: u32) -> u8 {
        if !self.protected_bios(addr) {
            if let Ok(value) = self.bus.read_byte(addr) { return value; }
        }
        if gamepak_rom(addr) { return (vacant_gamepak_halfword(addr) >> (8 * (addr & 1))) as u8; }
        (self.open_bus(addr) >> (8 * (addr & 3))) as u8
    }

    pub fn read_half(&mut self, addr: u32) -> Result<u16, Fault> {
        self.data_cycle(addr, 2, false)?;
        let value = self.sample_half(addr);
        self.bus.advance_cpu_access(1);
        Ok(value)
    }

    fn sample_half(&self, addr: u32) -> u16 {
        if save_bus(addr) { return u16::from(self.sample_byte(addr)) * 0x0101; }
        if !self.protected_bios(addr) {
            if let Ok(value) = self.bus.read_half(addr) { return value; }
        }
        if gamepak_rom(addr) { return vacant_gamepak_halfword(addr); }
        (self.open_bus(addr) >> (8 * (addr & 2))) as u16
    }

    pub fn read_word(&mut self, addr: u32) -> Result<u32, Fault> {
        // 批量读取普通内存按字对齐。八位卡带存档总线保留原地址选字节。
        let addr = if save_bus(addr) { addr } else { addr & !3 };
        self.data_cycle(addr, 4, false)?;
        let value = self.sample_word(addr);
        self.bus.advance_cpu_access(1);
        Ok(value)
    }

    fn sample_word(&self, addr: u32) -> u32 {
        if save_bus(addr) { return u32::from(self.sample_byte(addr)) * 0x0101_0101; }
        if !self.protected_bios(addr) {
            if let Ok(value) = self.bus.read_word(addr) { return value; }
        }
        if gamepak_rom(addr) {
            return u32::from(vacant_gamepak_halfword(addr))
                | (u32::from(vacant_gamepak_halfword(addr + 2)) << 16);
        }
        self.open_bus(addr)
    }

    pub fn load_half(&mut self, addr: u32) -> Result<u32, Fault> {
        let aligned = if save_bus(addr) { addr } else { addr & !1 };
        Ok(u32::from(self.read_half(aligned)?).rotate_right((addr & 1) * 8))
    }

    pub fn load_word(&mut self, addr: u32) -> Result<u32, Fault> {
        Ok(self.read_word(addr)?.rotate_right((addr & 3) * 8))
    }

    pub fn write_byte(&mut self, addr: u32, value: u8) -> Result<(), Fault> {
        self.data_cycle(addr, 1, true)?;
        guest_write(self.bus.write_byte(addr, value))
    }

    pub fn write_half(&mut self, addr: u32, value: u16) -> Result<(), Fault> {
        if save_bus(addr) { return self.write_byte(addr, (value >> (8 * (addr & 1))) as u8); }
        let addr = addr & !1;
        self.data_cycle(addr, 2, true)?;
        guest_write(self.bus.write_half(addr, value))
    }

    pub fn write_word(&mut self, addr: u32, value: u32) -> Result<(), Fault> {
        if save_bus(addr) { return self.write_byte(addr, (value >> (8 * (addr & 3))) as u8); }
        let addr = addr & !3;
        self.data_cycle(addr, 4, true)?;
        guest_write(self.bus.write_word(addr, value))
    }
}

fn guest_write(result: Result<(), Fault>) -> Result<(), Fault> {
    match result {
        Err(Fault::ReadOnly(_) | Fault::Unmapped(_)) => Ok(()),
        _ => result,
    }
}

fn bios_sine(angle: u8) -> i32 {
    const QUARTER: [i32; 65] = [
        0, 402, 803, 1205, 1605, 2005, 2404, 2801, 3196, 3589,
        3980, 4369, 4756, 5139, 5519, 5896, 6269, 6639, 7005, 7366,
        7723, 8075, 8423, 8765, 9102, 9434, 9759, 10079, 10393, 10701,
        11002, 11297, 11585, 11866, 12139, 12406, 12665, 12916, 13159, 13395,
        13622, 13842, 14053, 14255, 14449, 14634, 14810, 14978, 15136, 15286,
        15426, 15557, 15678, 15790, 15892, 15985, 16069, 16142, 16206, 16260,
        16305, 16339, 16364, 16379, 16384
    ];
    let phase = usize::from(angle & 63);
    let value = QUARTER[if angle & 64 == 0 { phase } else { 64 - phase }];
    if angle & 128 == 0 { value } else { -value }
}

// 按 emibios 0.2.2 在片内栈上的指令路径计时。向量、读服务号和返回取指由总线另计。
// 分派前的保存与查表共 21 拍，返回时恢复寄存器和状态共 16 拍。
const SWI_ENTER: u32 = 21;
const SWI_LEAVE: u32 = 16;
// Halt 的 bx lr 和服务返回，调用处流水线重填另计。
pub(crate) const HALT_LEAVE: u32 = 3 + SWI_LEAVE;

// 先把除数移到最高商位，再逐位试减。每多一位，归一化和试减各增加 6、7 拍。
// 首次试减后余量大于等于 2 时，进入较长的分支。
fn division_loop_cycles(n: u32, d: u32) -> u32 {
    let shifts = (n / d).ilog2();
    13 * shifts + if n - (d << shifts) >= 2 { 5 } else { 0 }
}

fn division_cycles(n: u32, d: u32) -> u32 {
    if d == 0 || d > n / 2 { 22 } else { 17 + division_loop_cycles(n, d) }
}

// 初值按两位一组确定，随后牛顿迭代，直到估计值不再下降。
// 每轮保留除法的商和平均值，调用者能读到最后一轮的 r3 和 r1。
fn bios_sqrt(regs: &mut [u32]) -> u32 {
    let n = regs[0];
    if n == 0 {
        regs[1] = 0;
        regs[3] = 1;
        return 51;
    }
    let shifts = (32 - n.leading_zeros()) / 2;
    let mut root = 1 << shifts;
    let mut cycles = if shifts == 0 { 11 } else { 7 + 6 * shifts };
    cycles += 3;
    if root < n >> shifts {
        root *= 2;
        cycles += 6;
    }
    loop {
        let small = root > n / 2;
        cycles += if small { 13 } else { 12 + division_loop_cycles(n, root) };
        let quotient = n / root;
        let next = (root + quotient) >> 1;
        if next >= root {
            regs[0] = root;
            regs[1] = next;
            regs[3] = quotient;
            return cycles + 5;
        }
        root = next;
        cycles += if small { 6 } else { 2 };
    }
}

// ARM 的乘法取低 32 位，再做算术右移。保留调用者可见的两个中间值。
fn bios_atan(t: i32, regs: &mut [u32]) -> u32 {
    // 34 条指令和返回重填，九次乘法的内部周期随乘数变化。
    let mut cycles = 36 + 2 * crate::multiply_cycles(t as u32, true);
    let a = -(t.wrapping_mul(t) >> 14);
    let mut b: i32 = 0xa9;
    for c in [0x390, 0x91c, 0xfb6, 0x16aa, 0x2081, 0x3651, 0xa2f9] {
        cycles += crate::multiply_cycles(b as u32, true);
        b = (b.wrapping_mul(a) >> 14) + c;
    }
    regs[0] = (t.wrapping_mul(b) >> 16) as u32;
    regs[1] = a as u32;
    regs[3] = b as u32;
    cycles
}

fn bios_atan2(regs: &mut [u32]) {
    let (x, y) = (regs[0] as i32, regs[1] as i32);
    regs[0] = if y == 0 {
        if x < 0 { 0x8000 } else { 0 }
    } else if x == 0 {
        if y < 0 { 0xc000 } else { 0x4000 }
    } else {
        let (ax, ay) = (x.wrapping_abs(), y.wrapping_abs());
        // 等长且同为负数时按纵轴折算。左移和有符号除法都保留 32 位回绕。
        if ax > ay || (ax == ay && (x >= 0 || y >= 0)) {
            bios_atan((y << 14).wrapping_div(x), regs);
            let base: u32 = if x < 0 { 0x8000 } else if y < 0 { 0x10000 } else { 0 };
            base.wrapping_add(regs[0])
        } else {
            bios_atan((x << 14).wrapping_div(y), regs);
            let base: u32 = if y < 0 { 0xc000 } else { 0x4000 };
            base.wrapping_sub(regs[0])
        }
    };
    // 服务退出时 r3 保存分派器的返回地址。轴上的输入不经过反正切多项式。
    regs[3] = 0x170;
}

#[cfg(any(test, feature = "iwram-write-log"))]
pub use diagnostic::{WriteRecord, WriteSource, WRITE_LOG_CAP};
#[cfg(any(test, feature = "iwram-write-log"))]
pub(crate) use diagnostic::WriteLog;
#[cfg(any(test, feature = "iwram-write-log"))]
mod diagnostic {
    use crate::Bus;

    pub const WRITE_LOG_CAP: usize = 64;

    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub enum WriteSource {
        #[default]
        Host,
        /// The issued opcode distinguishes STR, STRH, STRB, STM, PUSH and SWP.
        Cpu { opcode: u32, thumb: bool },
        Dma(u8),
        Swi(u8),
    }

    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct WriteRecord {
        /// Current CPU step, including stalls. None for standalone bus operations.
        pub pc: Option<u32>,
        /// Effective bus address, preserving mirror bits.
        pub addr: u32,
        pub width: u8,
        pub value: u32,
        pub source: WriteSource,
    }

    impl WriteRecord {
        /// Identify the instruction issuing a CPU write, including each beat of a block store.
        pub fn store_mnemonic(&self) -> Option<&'static str> {
            let WriteSource::Cpu { opcode, thumb } = self.source else { return None };
            Some(match (thumb, opcode, self.width) {
                (true, op, _) if op & 0xfe00 == 0xb400 => "PUSH",
                (true, op, _) if op & 0xf800 == 0xc000 => "STMIA",
                (false, op, _) if op & 0x0e00_0000 == 0x0800_0000 => "STM",
                (false, op, 1) if op & 0x0fb0_0ff0 == 0x0100_0090 => "SWPB",
                (false, op, _) if op & 0x0fb0_0ff0 == 0x0100_0090 => "SWP",
                (_, _, 4) => "STR",
                (_, _, 2) => "STRH",
                (_, _, 1) => "STRB",
                _ => return None,
            })
        }
    }

    pub(crate) struct WriteLog {
        lo: u32,
        hi: u32,
        pub(crate) pc: Option<u32>,
        pub(crate) source: WriteSource,
        // As in the instruction trace, compact on wrap for a contiguous borrowed window.
        entries: [WriteRecord; WRITE_LOG_CAP * 2],
        end: usize,
    }

    impl Bus {
        /// Watch writes overlapping an inclusive canonical IWRAM byte-address window.
        pub fn enable_write_log(&mut self, addr_lo: u32, addr_hi: u32) {
            self.write_log = Some(Box::new(WriteLog {
                lo: addr_lo, hi: addr_hi, pc: None, source: WriteSource::Host,
                entries: [WriteRecord::default(); WRITE_LOG_CAP * 2], end: 0,
            }));
        }

        pub fn write_log(&self) -> &[WriteRecord] {
            self.write_log.as_ref().map_or(&[], |log| {
                &log.entries[log.end.saturating_sub(WRITE_LOG_CAP)..log.end]
            })
        }

        pub fn clear_write_log(&mut self) {
            if let Some(log) = &mut self.write_log { log.end = 0; }
        }

        pub fn disable_write_log(&mut self) {
            self.write_log = None;
        }

        pub(crate) fn log_write(&mut self, addr: u32, bytes: &[u8]) {
            let Some(log) = &mut self.write_log else { return };
            let start = 0x0300_0000 | (addr & 0x7fff);
            let width = bytes.len() as u8;
            if log.lo > log.hi || start > log.hi || start + u32::from(width) <= log.lo { return; }
            let mut value = [0; 4];
            value[..bytes.len()].copy_from_slice(bytes);
            if log.end == log.entries.len() {
                log.entries.copy_within(WRITE_LOG_CAP.., 0);
                log.end = WRITE_LOG_CAP;
            }
            log.entries[log.end] = WriteRecord {
                pc: log.pc, addr, width, value: u32::from_le_bytes(value), source: log.source,
            };
            log.end += 1;
        }

        pub(super) fn log_reset_bytes(&mut self, offsets: std::ops::Range<u32>) {
            if self.write_log.is_some() {
                for offset in offsets { self.log_write(0x0300_0000 + offset, &[0]); }
            }
        }
    }
}

#[cfg(test)]
mod write_log_tests {
    use crate::{Bus, Cpu, Fault, RAM_START, ROM_START, WRITE_LOG_CAP, WriteRecord, WriteSource};

    const DST: u32 = 0x0300_0100;

    #[test]
    fn records_cpu_stores_and_filters_on_physical_bytes() {
        let opcodes = [0xe5801000, 0xe1c010b0, 0xe5c01001]; // STR, STRH, STRB
        let mut bus = Bus::new(&opcodes);
        let mut cpu = Cpu::new();
        cpu.regs[0] = DST + 0x8000;
        cpu.regs[1] = 0x12345678;
        bus.enable_write_log(DST + 1, DST + 1);
        bus.write_byte(DST, 0).unwrap();
        bus.write_byte(RAM_START + 1, 0).unwrap();
        for (i, opcode) in opcodes.into_iter().enumerate() {
            cpu.step(&mut bus).unwrap();
            let (offset, width, value) = [(0, 4, 0x12345678), (0, 2, 0x5678), (1, 1, 0x78)][i];
            assert_eq!(bus.write_log()[i].store_mnemonic(), Some(["STR", "STRH", "STRB"][i]));
            assert_eq!(bus.write_log()[i], WriteRecord {
                pc: Some(ROM_START + i as u32 * 4), addr: cpu.regs[0] + offset, width, value,
                source: WriteSource::Cpu { opcode, thumb: false },
            });
        }
        assert_eq!(bus.write_log().len(), 3);
    }

    #[test]
    fn keeps_latest_window_in_order_across_multiple_wraps() {
        let mut bus = Bus::new(&[]);
        bus.enable_write_log(DST, DST);
        for i in 0..(WRITE_LOG_CAP * 4 + 7) as u32 {
            bus.write_word(DST, i).unwrap();
            let history = bus.write_log();
            let start = (i + 1).saturating_sub(WRITE_LOG_CAP as u32);
            assert!(history.iter().map(|r| r.value).eq(start..=i));
        }
        bus.clear_write_log();
        assert!(bus.write_log().is_empty());
        bus.write_half(DST, 7).unwrap();
        assert_eq!(bus.write_log()[0].source, WriteSource::Host);
    }

    #[test]
    fn disabled_preserves_writes_and_faults() {
        let mut bus = Bus::new(&[]);
        for i in 0..2 {
            bus.write_word(DST, i).unwrap();
            assert_eq!(bus.read_word(DST), Ok(i));
            assert_eq!(bus.write_word(DST + 1, i), Err(Fault::Unaligned(DST + 1)));
            assert!(bus.write_log().is_empty());
            bus.enable_write_log(DST, DST);
            bus.disable_write_log();
        }
    }

    #[test]
    fn distinguishes_swi_copy_and_dma() {
        let mut bus = Bus::new(&[0xef0b0000]);
        let mut cpu = Cpu::new();
        cpu.regs[..3].copy_from_slice(&[RAM_START, DST, 1]);
        bus.write_word(RAM_START, 0x12345678).unwrap();
        bus.enable_write_log(DST, DST);
        cpu.step(&mut bus).unwrap();
        bus.write_word(0x0400_00d4, RAM_START).unwrap();
        bus.write_word(0x0400_00d8, DST).unwrap();
        bus.write_word(0x0400_00dc, 0x8400_0001).unwrap();
        bus.advance(32).unwrap();
        assert_eq!(bus.write_log(), &[
            WriteRecord { pc: Some(ROM_START), addr: DST, width: 2, value: 0x5678, source: WriteSource::Swi(11) },
            WriteRecord { pc: None, addr: DST, width: 4, value: 0x12345678, source: WriteSource::Dma(3) },
        ]);
    }
}
