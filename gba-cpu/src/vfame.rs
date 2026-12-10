#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum VfameType {
    Standard,
    George,
    #[allow(dead_code)]
    Alternate,
}

// TODO: VFAME_ALTERNATE 需要 CRC32 判据，暂不实现
const INIT_SEQUENCE: [u8; 16] = [
    0xb4, 0x00, 0x9f, 0xe5, 0x99, 0x10, 0xa0, 0xe3,
    0x00, 0x10, 0xc0, 0xe5, 0xac, 0x00, 0x9f, 0xe5,
];

pub fn detect(rom: &[u8]) -> Option<VfameType> {
    if rom.len() == 0x2000000 {
        return None;
    }
    // The cartridge header's entry and logo occupy the first 160 bytes.
    const TITLE: usize = 0xA0;
    // mGBA indexes 0x57 words into a uint32_t ROM buffer.
    const INIT: usize = 0x15C;
    let standard = rom.get(INIT..INIT + INIT_SEQUENCE.len()) == Some(&INIT_SEQUENCE[..])
        || rom.get(TITLE..TITLE + 16) == Some(&b"\0LORD\0WORD\0\0AKIJ"[..]);
    if rom.get(TITLE..TITLE + 12) == Some(&b"George Sango"[..]) {
        Some(VfameType::George)
    } else {
        // TODO: crc32 == 0x793A328F -> Alternate（src/gba/cart/vfame.c:87）
        standard.then_some(VfameType::Standard)
    }
}

fn pattern_right_shift2(a: u32) -> u32 {
    let mut value = (a & 0xffff) >> 2;
    if a & 3 == 2 {
        value += 0x8000;
    }
    if a & 0x10000 != 0 {
        value += 0x4000;
    }
    value
}

fn pattern16(addr: u32) -> u16 {
    let a = addr & 0x1fffff;
    let lo = a & 0xffff;
    let half = (a >> 1) & 0xffff;
    let value = match a >> 16 {
        0x00 | 0x01 => half,
        0x02 => lo,
        0x03 => lo.wrapping_add(1),
        0x04 => 0xffff - lo,
        0x05 => (0xffff - lo).wrapping_sub(1),
        0x06 => lo ^ 0xaaaa,
        0x07 => (lo ^ 0xaaaa).wrapping_add(1),
        0x08 => lo ^ 0x5555,
        0x09 => (lo ^ 0x5555).wrapping_sub(1),
        0x0a | 0x0b => pattern_right_shift2(a),
        0x0c | 0x0d => 0xffff - pattern_right_shift2(a),
        0x0e | 0x0f => pattern_right_shift2(a) ^ 0xaaaa,
        0x10 | 0x11 => pattern_right_shift2(a) ^ 0x5555,
        0x12 => 0xffff - (lo >> 1),
        0x13 => (0xffff - (lo >> 1)).wrapping_sub(0x8000),
        0x14 | 0x15 => half ^ 0xaaaa,
        0x16 | 0x17 => half ^ 0x5555,
        0x18 | 0x19 => half ^ 0xf0f0,
        0x1a | 0x1b => half ^ 0x0f0f,
        0x1c | 0x1d => half ^ 0xff00,
        0x1e | 0x1f => half ^ 0x00ff,
        _ => 0,
    };
    value as u16
}

pub fn pattern_value(addr: u32, bits: u32) -> u32 {
    let value = u32::from(pattern16(addr));
    match bits {
        8 if addr & 1 == 0 => value >> 8,
        8 => value & 0xff,
        16 => value,
        32 => (value << 2) + u32::from(pattern16(addr.wrapping_add(2))),
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pattern_matches_mgba_anchors() {
        assert_eq!(pattern_value(0x0919e1b0, 16), 0x0028);
        assert_eq!(pattern_value(0x0919e1a0, 16), 0x0020);
        assert_eq!(pattern_value(0x0919e100, 16), 0x0070);
        assert_eq!(pattern_value(0x0919e1b2, 16), 0x0029);
    }

    #[test]
    fn pattern_byte_split_is_high_then_low() {
        assert_eq!(pattern_value(0x0919e1b0, 8), 0);
        assert_eq!(pattern_value(0x0919e1b1, 8), 0x28);
    }

    #[test]
    fn detect_cartridges() {
        let mut rom = vec![0; 8192];
        assert_eq!(detect(&rom), None);
        rom[0x15C..0x16C].copy_from_slice(&INIT_SEQUENCE);
        assert_eq!(detect(&rom), Some(VfameType::Standard));
        rom.fill(0);
        rom[0xA0..0xB0].copy_from_slice(b"\0LORD\0WORD\0\0AKIJ");
        assert_eq!(detect(&rom), Some(VfameType::Standard));
        rom.fill(0);
        rom[0xA0..0xAC].copy_from_slice(b"George Sango");
        rom[0x15C..0x16C].copy_from_slice(&INIT_SEQUENCE);
        assert_eq!(detect(&rom), Some(VfameType::George));
        rom.resize(0x2000000, 0);
        assert_eq!(detect(&rom), None);
    }

    #[test]
    fn detect_matches_real_rom_headers() {
        let mut rom = vec![0; 0x400000];
        rom[0xA0..0xB0].copy_from_slice(b"George Sango\xff\xff\xff ");
        rom[0x15C..0x16C].copy_from_slice(&[
            0xb4, 0x00, 0x9f, 0xe5, 0x99, 0x10, 0xa0, 0xe3,
            0x00, 0x10, 0xc0, 0xe5, 0xac, 0x00, 0x9f, 0xe5,
        ]);
        assert_eq!(detect(&rom), Some(VfameType::George));

        rom[0xA0..0xB0].copy_from_slice(b"RockMan\0\0\0\0\x002003");
        assert_eq!(detect(&rom), Some(VfameType::Standard));

        rom[0xA0..0xB0].copy_from_slice(b"\0LORD\0WORD\0\0AKIJ");
        rom[0x15C..0x16C].copy_from_slice(&[
            0x54, 0x01, 0x9f, 0xe5, 0x03, 0x10, 0xa0, 0xe3,
            0x00, 0x10, 0xc0, 0xe5, 0x4c, 0x01, 0x9f, 0xe5,
        ]);
        assert_eq!(detect(&rom), Some(VfameType::Standard));
    }

    #[test]
    fn sram_rejects_writes_before_mode_change() {
        let mut sram = Sram::new(VfameType::Standard);
        sram.write(0, 0x42);
        assert_eq!(sram.read(0), 0xff);
    }

    fn enable(sram: &mut Sram) {
        for (index, byte) in [0x99, 0x02, 0x05, 0x02, 0x03].into_iter().enumerate() {
            sram.write(0xfff8 + index as u16, byte);
        }
        assert!(sram.accepting_mode_change);
    }

    #[test]
    fn sram_mode_change_enables_writes() {
        let mut sram = Sram::new(VfameType::Standard);
        enable(&mut sram);
        sram.write(0xfffe, 0);
        assert_eq!(sram.read(0x7ffe), 0);
        sram.write(0, 0x42);
        assert_eq!(sram.read(0), 0x42);
    }

    #[test]
    fn sram_mode_four_reorders_value() {
        let mut sram = Sram::new(VfameType::Standard);
        enable(&mut sram);
        sram.write(0xfffe, 4);
        sram.write(0, 1);
        assert_eq!(sram.read(0), 4);
    }

    #[test]
    fn reorder_bits_all_ones_is_identity() {
        for table in &ADDRESS_REORDERING {
            for row in table {
                assert_eq!(reorder_bits16(0xffff, row), 0xffff);
            }
        }
    }
}

const MODE_CHANGE_START_SEQUENCE: [u8; 5] = [0x99, 0x02, 0x05, 0x02, 0x03];
const MODE_CHANGE_END_SEQUENCE: [u8; 5] = [0x99, 0x03, 0x62, 0x02, 0x56];
const ADDRESS_REORDERING: [[[u8; 16]; 3]; 3] = [
    [
        [15, 14, 9, 1, 8, 10, 7, 3, 5, 11, 4, 0, 13, 12, 2, 6],
        [15, 7, 13, 5, 11, 6, 0, 9, 12, 2, 10, 14, 3, 1, 8, 4],
        [15, 0, 3, 12, 2, 4, 14, 13, 1, 8, 6, 7, 9, 5, 11, 10],
    ],
    [
        [15, 7, 13, 1, 11, 10, 14, 9, 12, 2, 4, 0, 3, 5, 8, 6],
        [15, 14, 3, 12, 8, 4, 0, 13, 5, 11, 6, 7, 9, 1, 2, 10],
        [15, 0, 9, 5, 2, 6, 7, 3, 1, 8, 10, 14, 13, 12, 11, 4],
    ],
    [
        [15, 0, 13, 5, 8, 4, 7, 3, 1, 2, 10, 14, 9, 12, 11, 6],
        [15, 7, 9, 1, 2, 6, 14, 13, 12, 11, 4, 0, 3, 5, 8, 10],
        [15, 14, 3, 12, 11, 10, 0, 9, 5, 8, 6, 7, 13, 1, 2, 4],
    ],
];
const VALUE_REORDERING: [[[u8; 8]; 3]; 3] = [
    [[5, 4, 3, 2, 1, 0, 7, 6], [3, 2, 1, 0, 7, 6, 5, 4], [1, 0, 7, 6, 5, 4, 3, 2]],
    [[3, 0, 7, 2, 1, 4, 5, 6], [1, 4, 3, 0, 5, 6, 7, 2], [5, 2, 1, 6, 7, 0, 3, 4]],
    [[5, 4, 7, 2, 1, 0, 3, 6], [1, 2, 3, 0, 5, 6, 7, 4], [3, 0, 1, 6, 7, 4, 5, 2]],
];

fn table_index(kind: VfameType) -> usize {
    match kind {
        VfameType::Standard => 0,
        VfameType::George => 1,
        VfameType::Alternate => 2,
    }
}

fn reorder_bits16(value: u16, reordering: &[u8; 16]) -> u16 {
    reordering.iter().fold(0, |bits, source| (bits << 1) | ((value >> source) & 1))
}

fn reorder_bits8(value: u8, reordering: &[u8; 8]) -> u8 {
    reordering.iter().fold(0, |bits, source| (bits << 1) | ((value >> source) & 1))
}

fn modify_sram_address(kind: VfameType, address: u16, mode: i32) -> u16 {
    match (mode & 3) as usize {
        0 => address,
        index => reorder_bits16(address, &ADDRESS_REORDERING[table_index(kind)][index - 1]),
    }
}

fn modify_sram_value(kind: VfameType, value: u8, mode: i32) -> u8 {
    let value = match ((mode & 0xf) >> 2) as usize {
        0 => value,
        index => reorder_bits8(value, &VALUE_REORDERING[table_index(kind)][index - 1]),
    };
    if mode & 0x80 != 0 { value ^ 0xaa } else { value }
}

pub struct Sram {
    kind: VfameType,
    data: Box<[u8]>,
    sram_mode: i32,
    rom_mode: i32,
    accepting_mode_change: bool,
    write_sequence: [u8; 5],
}

impl Sram {
    pub fn new(kind: VfameType) -> Self {
        Self {
            kind,
            data: vec![0xff; 0x8000].into_boxed_slice(),
            sram_mode: -1,
            rom_mode: -1,
            accepting_mode_change: false,
            write_sequence: [0; 5],
        }
    }

    pub fn write(&mut self, address: u16, value: u8) {
        if (0xfff8..=0xfffc).contains(&address) {
            self.write_sequence[(address - 0xfff8) as usize] = value;
            if address == 0xfffc {
                if self.write_sequence == MODE_CHANGE_START_SEQUENCE {
                    self.accepting_mode_change = true;
                }
                if self.write_sequence == MODE_CHANGE_END_SEQUENCE {
                    self.accepting_mode_change = false;
                }
            }
        }
        if self.accepting_mode_change {
            if address == 0xfffe {
                self.sram_mode = i32::from(value);
            } else if address == 0xfffd {
                self.rom_mode = i32::from(value);
            }
        }
        if self.sram_mode == -1 {
            return;
        }
        let address = modify_sram_address(self.kind, address, self.sram_mode);
        self.data[(address & 0x7fff) as usize] = modify_sram_value(self.kind, value, self.sram_mode);
    }

    pub fn read(&self, address: u16) -> u8 {
        self.data[(address & 0x7fff) as usize]
    }

    pub fn data(&self) -> &[u8] { &self.data }

    pub fn restore(&mut self, src: &[u8]) -> Result<(), ()> {
        if src.len() != self.data.len() { return Err(()); }
        self.data.copy_from_slice(src);
        Ok(())
    }
}
