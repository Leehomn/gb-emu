use crate::Fault;

const FLASH_BANK_SIZE: usize = 64 * 1024;
const SECTOR_SIZE: usize = 4096;
// 采用 mGBA 的估值。实际耗时随 Flash 芯片而变。
const FLASH_PROGRAM_CYCLES: u64 = 650;
const FLASH_ERASE_CYCLES: u64 = 30_000;
const EEPROM_WRITE_CYCLES: u64 = 108_368;

pub(crate) enum CartridgeSave {
    None,
    Sram(Box<[u8]>),
    Flash(Flash),
    Eeprom(Eeprom),
}

fn has_version_tag(bytes: &[u8], prefix: &[u8]) -> bool {
    bytes.strip_prefix(prefix)
        .and_then(|version| version.get(..3))
        .is_some_and(|version| version.iter().all(u8::is_ascii_digit))
}

// 两个汉化镜像保留了 EEPROM 标签，实际以字节访问 SRAM。
// 先筛选游戏码和长度，再校验整份镜像，避免影响同码的其他版本。
fn uses_patched_sram(rom: &[u8]) -> bool {
    let expected = match (rom.get(0xac..0xb0), rom.len()) {
        (Some(b"BTAJ"), 8_287_751) => 0x3380_0522, // 铁臂阿童木
        (Some(b"AZ8P"), 8_388_608) => 0x88c4_d436, // 超级方块战士 II
        _ => return false,
    };
    crc32(rom) == expected
}

pub(crate) fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = u32::MAX;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ if crc & 1 != 0 { 0xedb8_8320 } else { 0 };
        }
    }
    !crc
}

#[test]
fn crc32_matches_standard_check_value() {
    assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
}

impl CartridgeSave {
    pub(crate) fn from_rom(rom: &[u8]) -> Self {
        if uses_patched_sram(rom) {
            return Self::Sram(vec![0xFF; 32 * 1024].into_boxed_slice());
        }
        for (index, &byte) in rom.iter().enumerate() {
            let suffix = &rom[index..];
            match byte {
                b'F' if has_version_tag(suffix, b"FLASH1M_V") => return Self::Flash(Flash::new(2)),
                b'F' if has_version_tag(suffix, b"FLASH512_V") || has_version_tag(suffix, b"FLASH_V") => {
                    return Self::Flash(Flash::new(1));
                }
                b'E' if has_version_tag(suffix, b"EEPROM_V") => return Self::Eeprom(Eeprom::default()),
                b'S' if has_version_tag(suffix, b"SRAM_V") || has_version_tag(suffix, b"SRAM_F_V") => {
                    return Self::Sram(vec![0xFF; 32 * 1024].into_boxed_slice());
                }
                _ => {}
            }
        }
        Self::None
    }

    pub(crate) fn data(&self) -> &[u8] {
        match self {
            Self::None => &[],
            Self::Sram(data) => data,
            Self::Flash(flash) => &flash.data,
            Self::Eeprom(eeprom) => &eeprom.data,
        }
    }

    pub(crate) fn restore(&mut self, data: &[u8]) -> Result<(), Fault> {
        let storage: &mut [u8] = match self {
            Self::None if data.is_empty() => return Ok(()),
            Self::Sram(storage) if storage.len() == data.len() => storage,
            Self::Flash(flash) if flash.data.len() == data.len() => {
                flash.reset();
                &mut flash.data
            }
            Self::Eeprom(eeprom) if matches!(data.len(), 512 | 8192) => {
                *eeprom = Eeprom::default();
                eeprom.data.resize(data.len(), 0xFF);
                &mut eeprom.data
            }
            _ => return Err(Fault::InvalidSaveSize(data.len())),
        };
        storage.copy_from_slice(data);
        Ok(())
    }

    pub(crate) fn read_byte(&self, addr: u32, clock: u64) -> u8 {
        match self {
            Self::Sram(data) => data[(addr & 0x7FFF) as usize],
            Self::Flash(flash) => flash.read(addr as u16, clock),
            Self::None | Self::Eeprom(_) => 0xFF,
        }
    }

    pub(crate) fn write_byte(&mut self, addr: u32, value: u8, clock: u64) {
        match self {
            Self::Sram(data) => data[(addr & 0x7FFF) as usize] = value,
            Self::Flash(flash) => flash.write(addr as u16, value, clock),
            Self::None | Self::Eeprom(_) => {}
        }
    }
}

pub(crate) struct Flash {
    data: Box<[u8]>,
    bank: usize,
    id_mode: bool,
    command: FlashCommand,
    busy: Option<FlashBusy>,
}

struct FlashBusy {
    range: std::ops::Range<usize>,
    until: u64,
}

#[derive(Default)]
enum FlashCommand {
    #[default]
    Idle,
    UnlockSecond { erase: bool },
    Unlocked { erase: bool },
    EraseUnlock,
    Program,
    Bank,
}

impl Flash {
    fn new(banks: usize) -> Self {
        Self {
            data: vec![0xFF; banks * FLASH_BANK_SIZE].into_boxed_slice(),
            bank: 0,
            id_mode: false,
            command: FlashCommand::Idle,
            busy: None,
        }
    }

    fn reset(&mut self) {
        self.bank = 0;
        self.id_mode = false;
        self.command = FlashCommand::Idle;
        self.busy = None;
    }

    fn active_operation(&self, clock: u64) -> Option<&FlashBusy> {
        self.busy.as_ref().filter(|operation| (clock.wrapping_sub(operation.until) as i64) < 0)
    }

    fn read(&self, addr: u16, clock: u64) -> u8 {
        let index = self.bank * FLASH_BANK_SIZE + usize::from(addr);
        let value = self.data[index];
        if self.active_operation(clock).is_some_and(|operation| operation.range.contains(&index)) {
            // 忙碌时 DQ7 为最终数据最高位的反码。
            return (value ^ 0x80) & 0x80;
        }
        match (self.id_mode, addr) {
            (true, 0) => 0xC2,
            (true, 1) if self.data.len() == FLASH_BANK_SIZE => 0x1C,
            (true, 1) => 0x09,
            _ => value,
        }
    }

    fn write(&mut self, addr: u16, value: u8, clock: u64) {
        use FlashCommand::*;

        if self.active_operation(clock).is_some() { return; }
        self.busy = None;
        let command = std::mem::take(&mut self.command);
        let index = self.bank * FLASH_BANK_SIZE + usize::from(addr);
        self.command = match (command, addr, value) {
            (Program, _, _) => {
                self.data[index] &= value;
                self.busy = Some(FlashBusy { range: index..index + 1, until: clock.wrapping_add(FLASH_PROGRAM_CYCLES) });
                Idle
            }
            (Bank, 0, 0..=1) if self.data.len() == 2 * FLASH_BANK_SIZE => {
                self.bank = usize::from(value);
                Idle
            }
            (Idle, 0x5555, 0xAA) => UnlockSecond { erase: false },
            (EraseUnlock, 0x5555, 0xAA) => UnlockSecond { erase: true },
            (UnlockSecond { erase }, 0x2AAA, 0x55) => Unlocked { erase },
            (Unlocked { erase: true }, 0x5555, 0x10) => {
                self.data.fill(0xFF);
                self.busy = Some(FlashBusy { range: 0..self.data.len(), until: clock.wrapping_add(FLASH_ERASE_CYCLES) });
                Idle
            }
            (Unlocked { erase: true }, _, 0x30) if index % SECTOR_SIZE == 0 => {
                let range = index..index + SECTOR_SIZE;
                self.data[range.clone()].fill(0xFF);
                self.busy = Some(FlashBusy { range, until: clock.wrapping_add(FLASH_ERASE_CYCLES) });
                Idle
            }
            (Unlocked { erase: false }, 0x5555, 0x90) => {
                self.id_mode = true;
                Idle
            }
            (_, 0x5555, 0xF0) => {
                self.id_mode = false;
                Idle
            }
            (Unlocked { erase: false }, 0x5555, 0x80) => EraseUnlock,
            (Unlocked { erase: false }, 0x5555, 0xA0) => Program,
            (Unlocked { erase: false }, 0x5555, 0xB0) => Bank,
            _ => Idle,
        };
    }
}

pub(crate) struct Eeprom {
    data: Vec<u8>,
    command: Vec<u8>,
    output: u64,
    output_bits: u8,
    busy_until: Option<u64>,
}

impl Default for Eeprom {
    fn default() -> Self {
        Self {
            data: vec![0xFF; 512],
            command: Vec::with_capacity(81),
            output: 0,
            output_bits: 0,
            busy_until: None,
        }
    }
}

impl Eeprom {
    pub(crate) fn addressed(addr: u32, rom_len: usize) -> bool {
        addr >> 24 == 0x0D && (rom_len <= 16 * 1024 * 1024 || addr >= 0x0DFF_FF00)
    }

    pub(crate) fn ready(&self, clock: u64) -> u16 {
        u16::from(self.busy_until.is_none_or(|until| clock.wrapping_sub(until) as i64 >= 0))
    }

    pub(crate) fn write_bit(&mut self, value: u16, remaining: u32, first: bool, clock: u64) {
        if first {
            self.command.clear();
            self.output_bits = 0;
        }
        if self.command.len() < 82 {
            self.command.push((value & 1) as u8);
        }
        if remaining != 1 || self.ready(clock) == 0 { return; }

        let (address_bits, writing) = match (self.command.as_slice(), self.command.len()) {
            // 部分读例程未初始化最后一位。按 DMA 长度结束读命令，写命令仍要求末位为零。
            ([1, 1, ..], 9) => (6, false),
            ([1, 1, ..], 17) => (14, false),
            ([1, 0, .., 0], 73) => (6, true),
            ([1, 0, .., 0], 81) => (14, true),
            _ => return,
        };
        if address_bits == 14 {
            self.data.resize(8192, 0xFF);
        }
        let data_start = 2 + address_bits;
        let block = usize::from(bits_to_u64(&self.command[2..data_start]) as u16 & 0x03FF);
        let page = &mut self.data[block * 8..block * 8 + 8];
        if writing {
            page.copy_from_slice(&bits_to_u64(&self.command[data_start..data_start + 64]).to_be_bytes());
            self.busy_until = Some(clock.wrapping_add(EEPROM_WRITE_CYCLES));
        } else {
            self.output = u64::from_be_bytes(page.try_into().unwrap());
            self.output_bits = 68;
        }
    }

    pub(crate) fn read_bit(&mut self, clock: u64) -> u16 {
        if self.output_bits == 0 { return self.ready(clock); }
        self.output_bits -= 1;
        if self.output_bits >= 64 { 0 } else { ((self.output >> self.output_bits) & 1) as u16 }
    }
}

fn bits_to_u64(bits: &[u8]) -> u64 {
    bits.iter().fold(0, |value, &bit| value << 1 | u64::from(bit))
}
