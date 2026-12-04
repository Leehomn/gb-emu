use crate::{Bus, Fault};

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
}

impl<'a> CpuBus<'a> {
    pub fn new(bus: &'a mut Bus, pc: u32, width: u32, decoded: Option<u32>) -> Self {
        Self { bus, pc, width, decoded, fetched: None, fetch_pending: true,
            previous_data: None, read_data: false, data_after_dma: false, jumped: false }
    }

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

    pub fn biosless_swi(&mut self, service: u8, args: &mut [u32]) -> Result<bool, Fault> {
        match service {
            2 | 3 => {
                self.fetch(true)?;
                self.bus.hw.set_power(if service == 2 { 0 } else { 0x80 });
            }
            5 => self.bus.wait_for_vblank()?,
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
                    return Ok(true);
                }
                if fast {
                    // GBATEK「BIOS Memory Copy / CpuFastSet」：整块先读后写；填充只做一次 LDR。
                    let mut block = [0; 8];
                    if fill { block.fill(self.load_word(src)?); }
                    for _ in 0..count.div_ceil(8) {
                        if !fill {
                            for slot in &mut block {
                                *slot = self.read_word(src)?;
                                src = src.wrapping_add(4);
                            }
                        }
                        for value in block {
                            self.write_word(dst, value)?;
                            dst = dst.wrapping_add(4);
                        }
                    }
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
            _ => return Ok(false),
        }
        Ok(true)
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
