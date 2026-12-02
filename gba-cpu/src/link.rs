/// Exchange one outgoing SO bit for the SI bit sampled at the same clock edge.
pub trait SioPeer: Send + Sync {
    fn exchange_bit(&mut self, outgoing: bool) -> bool;
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LinkPhase {
    #[default]
    Idle,
    Handshake,
    Transfer,
}

#[derive(Default)]
pub struct LinkState {
    pub connected: u8,
    pub master: u8,
    pub data_slots: [u32; 4],
    pub phase: LinkPhase,
    pub slot_index: u8,
    pub bit_index: u8,
}

impl LinkState {
    /// Start one round with a connected master and at least one other station.
    pub fn start(&mut self) -> bool {
        if self.phase != LinkPhase::Idle
            || self.master >= 4
            || self.connected & (1 << self.master) == 0
            || (self.connected & 0xf).count_ones() < 2
        {
            return false;
        }
        self.slot_index = self.master;
        self.bit_index = 0;
        self.phase = LinkPhase::Handshake;
        true
    }

    /// Advance one logical step. Each connected slot has a 16-bit payload.
    pub fn link_tick(&mut self) {
        match self.phase {
            LinkPhase::Idle => {}
            LinkPhase::Handshake => self.phase = LinkPhase::Transfer,
            LinkPhase::Transfer => {
                self.bit_index += 1;
                if self.bit_index == 16 {
                    self.bit_index = 0;
                    for _ in 0..4 {
                        self.slot_index = (self.slot_index + 1) % 4;
                        if self.slot_index == self.master {
                            self.phase = LinkPhase::Idle;
                            break;
                        }
                        if self.connected & (1 << self.slot_index) != 0 {
                            break;
                        }
                    }
                }
            }
        }
    }
}
