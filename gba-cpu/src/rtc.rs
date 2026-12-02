use crate::Fault;

pub(crate) const DATA: u32 = 0x0800_00c4;
const DIR: u32 = DATA + 2;
const CONTROL: u32 = DATA + 4;

enum Transfer {
    Idle,
    Command(u8),
    Receive([u8; 7]),
    Send([u8; 7], usize),
}

pub(crate) struct Rtc {
    date: [u8; 7],
    wall: u64,
    latch: u8,
    direction: u8,
    readable: bool,
    sio: u8,
    transfer: Transfer,
    bit: usize,
}

fn bcd(value: u8) -> u8 { (value / 10) << 4 | value % 10 }
fn decimal(value: u8) -> u8 { (value >> 4) * 10 + (value & 15) }

fn month_days(year: u8, month: u8) -> u8 {
    match month {
        2 => 28 + u8::from(year % 4 == 0),
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

fn valid(date: [u8; 7]) -> bool {
    let [year, month, day, weekday, hour, minute, second] = date.map(decimal);
    date.iter().all(|byte| byte & 15 < 10 && byte >> 4 < 10)
        && (1..=12).contains(&month) && (1..=month_days(year, month)).contains(&day)
        && weekday < 7 && hour < 24 && minute < 60 && second < 60
}

impl Rtc {
    pub(crate) fn new(now: u64) -> Self {
        let mut rtc = Self { date: [0x70, 1, 1, 4, 0, 0, 0], wall: 0, latch: 0,
            direction: 0, readable: false, sio: 0, transfer: Transfer::Idle, bit: 0 };
        rtc.tick_to(now);
        rtc
    }

    pub(crate) fn tick_to(&mut self, now: u64) {
        if now <= self.wall { return; }
        let elapsed = now - self.wall;
        self.wall = now;
        let [mut year, mut month, day, weekday, hour, minute, second] = self.date.map(decimal);
        let time = elapsed % 86400 + u64::from(hour) * 3600 + u64::from(minute) * 60 + u64::from(second);
        let days = elapsed / 86400 + time / 86400;
        let mut index = u64::from(day - 1) + days % 36525;
        while index >= u64::from(month_days(year, month)) {
            index -= u64::from(month_days(year, month));
            if month == 12 { month = 1; year = (year + 1) % 100; } else { month += 1; }
        }
        self.date = [year, month, index as u8 + 1, (weekday + (days % 7) as u8) % 7,
            (time / 3600 % 24) as u8, (time / 60 % 60) as u8, (time % 60) as u8].map(bcd);
    }

    pub(crate) fn save(&self) -> [u8; 19] {
        let mut bytes = [0; 19];
        bytes[..4].copy_from_slice(b"RTC1");
        bytes[4..11].copy_from_slice(&self.date);
        bytes[11..].copy_from_slice(&self.wall.to_le_bytes());
        bytes
    }

    pub(crate) fn restore(bytes: &[u8]) -> Result<Self, Fault> {
        if bytes.len() != 19 || !bytes.starts_with(b"RTC1") { return Err(Fault::InvalidRtcSave); }
        let date = bytes[4..11].try_into().unwrap();
        if !valid(date) { return Err(Fault::InvalidRtcSave); }
        Ok(Self { date, wall: u64::from_le_bytes(bytes[11..].try_into().unwrap()), ..Self::new(0) })
    }

    pub(crate) fn read(&self, addr: u32) -> Option<u8> {
        if !self.readable { return None; }
        Some(match addr {
            DATA => self.latch & self.direction | self.sio & !self.direction,
            DIR => self.direction,
            CONTROL => 1,
            _ => return None,
        })
    }

    pub(crate) fn write(&mut self, addr: u32, value: u8) -> bool {
        let old = self.latch & self.direction;
        match addr {
            DATA => self.latch = value & 15,
            DIR => self.direction = value & 15,
            CONTROL => { self.readable = value & 1 != 0; return true; }
            _ => return false,
        }
        let pins = self.latch & self.direction;
        if pins & 4 == 0 || old & 4 == 0 {
            self.transfer = if pins & 4 == 0 { Transfer::Idle } else { Transfer::Command(0) };
            self.bit = 0;
            self.sio = 0;
        } else if (old ^ pins) & 1 != 0 {
            let input = (pins >> 1) & 1;
            match &mut self.transfer {
                Transfer::Command(command) if pins & 1 != 0 && self.direction & 2 != 0 => {
                    *command = (*command << 1) | input;
                    self.bit += 1;
                    if self.bit == 8 {
                        self.bit = 0;
                        self.transfer = match *command {
                            0x64 => Transfer::Receive([0; 7]),
                            0x65 => Transfer::Send(self.date, 56),
                            0x63 => Transfer::Send([0x40, 0, 0, 0, 0, 0, 0], 8),
                            _ => Transfer::Idle,
                        };
                    }
                }
                Transfer::Receive(bytes) if pins & 1 != 0 && self.direction & 2 != 0 => {
                    bytes[self.bit / 8] |= input << (self.bit % 8);
                    self.bit += 1;
                    if self.bit == 56 {
                        if valid(*bytes) { self.date = *bytes; }
                        self.transfer = Transfer::Idle;
                    }
                }
                Transfer::Send(bytes, bits) if pins & 1 == 0 && self.direction & 2 == 0 => {
                    self.sio = ((bytes[self.bit / 8] >> (self.bit % 8)) & 1) << 1;
                    self.bit += 1;
                    if self.bit == *bits { self.transfer = Transfer::Idle; }
                }
                _ => {}
            }
        }
        true
    }
}
