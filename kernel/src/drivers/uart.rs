//! uart.rs —— 平台配置指定的 EL1 PL011 调试串口驱动
//!
//! EBS 前通常使用 UEFI console；交接阶段可使用平台指定的诊断串口。
//! EBS 后 EL1 从可信平台配置取得 PL011 的 CPU PA,
//! 调 uart::init(base) 后, 这里才真正写 MMIO UART。

use core::ptr::{read_volatile, write_volatile};

const PL011_DR: usize = 0x00; // 数据寄存器偏移: 写=发字符, 读=收字符
const PL011_FR: usize = 0x18; // 标志寄存器偏移: 读状态
const PL011_FR_TXFF: u32 = 1 << 5; // FR 的第 5 位: 1 = 发送 FIFO 满了 (不能写)

static mut UART_BASE: u64 = 0;

/// 初始化运行时 UART MMIO 基址。
///
/// base 是可信平台配置中的物理地址。init_el1_memory 为该地址建立 Device 类型的
/// 恒等映射，使 PL011 在 EL1 切换页表后仍能通过相同的地址访问。
pub fn init(base: u64) {
    unsafe {
        UART_BASE = base;
    }
}

/// 发一个字符到串口
/// 先忙等 FR 的 TXFF=0 (FIFO 有空位), 再写 DR
pub fn putc(c: u8) {
    unsafe {
        let base = UART_BASE;
        if base == 0 {
            return;
        }
        let uart = base as *mut u8;
        // 当 TX FF (Transmit FIFO Full) 位=1 时, FIFO 满了, 短暂等待。
        // bring-up 阶段不能让串口状态把内核永久卡死, 所以这里有限自旋。
        for _ in 0..100_000 {
            if (read_volatile(uart.add(PL011_FR) as *const u32) & PL011_FR_TXFF) == 0 {
                break;
            }
        }
        // 往数据寄存器写一个字节 = 串口发出去
        write_volatile(uart.add(PL011_DR) as *mut u32, c as u32);
    }
}

/// 发字符串
/// \n 自动补 \r (终端的换行需要 \r\n 光标才能回到行首)
pub fn puts(s: &str) {
    for &b in s.as_bytes() {
        if b == b'\n' {
            putc(b'\r');
        }
        putc(b);
    }
}

/// 发 64 位数的 16 进制格式 (固定 16 位)
/// 用于调试打印地址和状态码, 如 puts("0x00000000deadbeef")
pub fn hex(v: u64) {
    puts("0x");
    let mut shift = 60;
    loop {
        let nibble = ((v >> shift) & 0xf) as u8;
        let ch = if nibble < 10 {
            b'0' + nibble
        } else {
            b'a' + (nibble - 10)
        };
        putc(ch);
        if shift == 0 {
            break;
        }
        shift -= 4;
    }
}
