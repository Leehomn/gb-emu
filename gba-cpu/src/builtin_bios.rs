//! 实验性 ARM 引导镜像。只模拟本项目的入口协议，不含零售 BIOS 内容。
use crate::{Bus, Cpu, Fault};
use crate::cpu_bus::CpuBus;

pub(crate) const DISPATCH: u32 = 0x100;
pub(crate) const IRQ_RETURN: u32 = 0x13c;
pub(crate) const BRIDGE: u32 = 0xe7f0_00f0;

pub(crate) fn irq_word(address: u32) -> Option<u32> {
    Some(match address {
        0x018 => 0xea00_0042, // 跳到 0x128
        0x128 => 0xe92d_500f, // 保存 r0–r3、r12、lr
        0x12c => 0xe3a0_0301,
        0x130 => 0xe28f_e000,
        0x134 => 0xe510_f004, // 从 0x03fffffc 读取当前中断入口
        0x138 => 0xe8bd_500f,
        IRQ_RETURN => 0xe25e_f004, // 恢复 CPSR 并返回
        0x144 => 0xe55e_c002,
        _ => return None,
    })
}

fn image() -> Vec<u8> {
    let mut bytes = vec![0; 0x4000];
    let mut set = |address: usize, word: u32| {
        bytes[address..address + 4].copy_from_slice(&word.to_le_bytes());
    };
    for addr in (0..0x20).step_by(4) {
        set(addr, 0xeaff_fffe); // 未支持的异常停在各自的向量
    }
    set(0, 0xea00_000e); // 复位入口 0x40
    set(8, 0xea00_003c); // SWI 入口 0x100
    set(0x40, 0xe59f_d038); // SVC 栈，常量在 0x80
    set(0x44, 0xe321_f0d2); // IRQ 模式，屏蔽中断
    set(0x48, 0xe59f_d034);
    set(0x4c, 0xe321_f0df); // 系统模式
    set(0x50, 0xe59f_d030);
    set(0x54, 0xe3a0_0301);
    set(0x58, 0xe3a0_1001);
    set(0x5c, 0xe5c0_1300); // POSTFLG = 1
    set(0x60, 0xe3a0_0000);
    set(0x64, 0xe3a0_1000);
    set(0x68, 0xe321_f01f); // 系统模式，允许中断
    set(0x6c, 0xe3a0_f302); // 进入 0x08000000
    set(0x74, 0xe129_f000); // 跳转时预取的字
    set(0x80, 0x0300_7fe0);
    set(0x84, 0x0300_7fa0);
    set(0x88, 0x0300_7f00);
    set(DISPATCH as usize, BRIDGE);
    set(DISPATCH as usize + 8, 0xe3a0_2004);
    for addr in (0x18..=0x144).step_by(4) {
        if let Some(word) = irq_word(addr) { set(addr as usize, word); }
    }
    bytes
}

impl Bus {
    /// 安装内置实验镜像，配合 Cpu::from_reset 使用。外部镜像保持独立。
    pub fn load_builtin_bios(&mut self) -> Result<(), Fault> {
        self.load_bios(image())?;
        self.builtin_bios = true;
        Ok(())
    }
}

impl Cpu {
    // 只有内置镜像的 SVC 向量入口能触发。ARM 和 Thumb 的服务号均在 LR - 2。
    pub(crate) fn dispatch_builtin_swi(&mut self, bus: &mut CpuBus<'_>) -> Result<u32, Fault> {
        let resume = self.regs[14];
        let service = bus.read_byte(resume.wrapping_sub(2))?;
        self.apply_cpsr(self.spsr[3]);
        let origin = resume.wrapping_sub(self.instruction_width());
        if !bus.biosless_swi(service, self)? {
            return Err(Fault::Unsupported(BRIDGE));
        }
        // 等待中断和除零重试必须回到卡带的 SWI，不能以系统模式重入分派入口。
        let target = match bus.swi_next_pc() {
            DISPATCH => origin,
            next if next == DISPATCH + 4 => resume,
            target => target,
        };
        Ok(bus.jump(target))
    }
}
