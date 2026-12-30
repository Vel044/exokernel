//! 外核镜像根模块。boot::efi 对接固件，boot::head 建立主核环境，init 负责 EL1 初始化。

#![no_std] // 不用 Rust 标准库 (裸机, 没有操作系统)
#![no_main] // 固件通过 PE 头中的入口地址调用导出为 efi_main 的 efi_pe_entry。

// ═══════════════════════════════════════════════════════════════════
// mrs!/msr! 宏 —— 读写 ARM 系统寄存器
//   例: let v = mrs!("sctlr_el2");    // 读 SCTLR_EL2
//       msr!("hcr_el2", 1 << 31);     // 写 HCR_EL2
// ═══════════════════════════════════════════════════════════════════

/// 读系统寄存器: mrs 指令 (Move System Register)
#[macro_export]
macro_rules! mrs {
    ($reg:literal) => {{
        let v: u64;
        unsafe {
            core::arch::asm!(concat!("mrs {}, ", $reg), out(reg) v, options(nomem, nostack));
        }
        v
    }};
}

/// 写系统寄存器: msr 指令 (Move System Register)
#[macro_export]
macro_rules! msr {
    ($reg:literal, $val:expr) => {{
        let v: u64 = $val;
        unsafe {
            core::arch::asm!(concat!("msr ", $reg, ", {}"), in(reg) v, options(nomem, nostack));
        }
    }};
}

// 按机制、对象和策略分层；下面的 crate 内别名保持原有路径，
// 让本次目录重构不改变内核行为。
mod arch;
mod boot;
mod config;
mod drivers;
mod init;
mod interrupt;
mod memory;
mod object;
mod resource;
mod scheduler;
mod sync;
mod syscall;

pub(crate) use arch::aarch64::vectors;
pub(crate) use boot::elf;
pub(crate) use drivers::uart;
pub(crate) use interrupt::gic;
pub(crate) use memory::{frame, mmu, physical as mem, vspace};
pub(crate) use object::{ipc, task, thread};
pub(crate) use resource::{protect, resources};
pub(crate) use syscall::dispatch as trap;

/// EFI 交接和正式内核共用直接串口，避免退出服务后的错误路径再访问固件控制台。
#[panic_handler]
fn panic(info: &core::panic::PanicInfo<'_>) -> ! {
    use core::fmt::Write;
    struct Console;
    impl Write for Console {
        fn write_str(&mut self, text: &str) -> core::fmt::Result {
            uart::puts(text);
            Ok(())
        }
    }
    let _ = writeln!(Console, "\n[exo] {info}");
    loop {
        // 已无法继续启动或调度，等待事件而不再调用固件。
        unsafe { core::arch::asm!("wfe", options(nomem, nostack)) };
    }
}
