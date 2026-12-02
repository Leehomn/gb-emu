/// Exchange one outgoing SO bit for the SI bit sampled at the same clock edge.
pub trait SioPeer: Send + Sync {
    fn exchange_bit(&mut self, outgoing: bool) -> bool;
    /// Poll a remote UART data bit when this endpoint has nothing to transmit.
    fn receive_bit(&mut self) -> Option<bool> { None }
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

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// One master clock step for handshake, then sixteen steps per connected slot.
/// Baud selection is retained in SIOCNT; physical edge timing is not modeled.
#[derive(Default)]
pub struct LinkCable {
    round: LinkState,
    ready: u8,
    irq_enabled: u8,
    pending: [Arc<AtomicBool>; 4],
    send: [u16; 4],
    received: [u16; 4],
    error: bool,
}

impl LinkCable {
    /// Attach stations in cable order. Port zero supplies the clock.
    pub fn connect(stations: &mut [&mut crate::Bus]) -> Result<(), &'static str> {
        if !(2..=4).contains(&stations.len()) {
            return Err("a multiplayer cable requires two to four stations");
        }
        let mut cable = Self {
            received: [0xffff; 4],
            ..Self::default()
        };
        cable.round.connected = (1 << stations.len()) - 1;
        let cable = Arc::new(Mutex::new(cable));
        for (id, bus) in stations.iter_mut().enumerate() {
            let pending = cable.lock().unwrap().pending[id].clone();
            bus.hw.attach_link(LinkPort {
                id,
                cable: cable.clone(),
                pending,
            });
        }
        Ok(())
    }

    fn ready(&self) -> bool {
        self.ready & 1 != 0 && self.ready == self.round.connected && self.ready.count_ones() >= 2
    }

    fn abort(&mut self) {
        if self.round.phase != LinkPhase::Idle {
            self.round.phase = LinkPhase::Idle;
            self.error = true;
        }
    }
}

pub(crate) struct LinkPort {
    id: usize,
    cable: Arc<Mutex<LinkCable>>,
    pending: Arc<AtomicBool>,
}

impl LinkPort {
    pub fn irq(&self) -> bool {
        self.pending.load(Ordering::SeqCst)
    }
    pub fn clear_irq(&self) {
        self.pending.store(false, Ordering::SeqCst);
    }

    pub fn configure(&self, active: bool, irq: bool, send: u16, start: bool) {
        let mut c = self.cable.lock().unwrap();
        let mask = 1 << self.id;
        c.ready = (c.ready & !mask) | if active { mask } else { 0 };
        c.irq_enabled = (c.irq_enabled & !mask) | if irq { mask } else { 0 };
        c.send[self.id] = send;
        if !active {
            c.abort();
        } else if start && self.id == 0 && c.round.phase == LinkPhase::Idle {
            c.error = !c.ready();
            if !c.error && c.round.start() {
                c.round.data_slots = c.send.map(u32::from);
                c.received.fill(0xffff);
            }
        }
    }

    pub fn status(&self) -> u16 {
        let c = self.cable.lock().unwrap();
        ((self.id as u16) << 4)
            | (u16::from(self.id != 0) << 2)
            | (u16::from(c.ready()) << 3)
            | (u16::from(c.error) << 6)
            | (u16::from(c.round.phase != LinkPhase::Idle) << 7)
    }

    pub fn received(&self, slot: usize) -> u16 {
        self.cable.lock().unwrap().received[slot]
    }

    pub fn tick(&self) {
        if self.id != 0 {
            return;
        }
        let mut c = self.cable.lock().unwrap();
        if c.round.phase == LinkPhase::Idle {
            return;
        }
        if c.round.phase == LinkPhase::Transfer && c.round.bit_index == 15 {
            let slot = c.round.slot_index as usize;
            c.received[slot] = c.round.data_slots[slot] as u16;
        }
        c.round.link_tick();
        if c.round.phase == LinkPhase::Idle {
            for (id, pending) in c.pending.iter().enumerate() {
                if c.irq_enabled & c.round.connected & (1 << id) != 0 {
                    pending.store(true, Ordering::SeqCst);
                }
            }
        }
    }
}

impl Drop for LinkPort {
    fn drop(&mut self) {
        let mut c = self.cable.lock().unwrap();
        c.abort();
        c.round.connected &= !(1 << self.id);
        c.ready &= !(1 << self.id);
    }
}
