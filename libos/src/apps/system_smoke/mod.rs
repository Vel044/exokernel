//! Kernel/libOS唯一综合验收入口。
//!
//! 各资源接口仍按职责分文件测试，本模块只规定执行顺序。这样构建系统只需
//! 一个`system-smoke` feature，同时读代码时可以独立查看内存、IPC、调度和
//! 机器人并发链路。

mod frame;
mod ipc;
mod priority;
mod robot;

pub fn run(info: &crate::drivers::platform::DeviceInfo) -> ! {
    crate::runtime::puts(b"[libos] ===== system smoke start =====\r\n");
    dtb_handoff_smoke(info);
    frame::run();
    ipc::run();
    priority::run();
    robot::run(info)
}

/// 验证完整 DTB 可读，且交接映射不能被资源系统调用覆盖。
fn dtb_handoff_smoke(info: &crate::drivers::platform::DeviceInfo) {
    use exo_abi::{
        PAGE_SIZE, USER_BOOT_INFO_END, USER_BOOT_INFO_EXTRA_VA, USER_BOOT_INFO_HEADER_SIZE,
        USER_BOOT_INFO_VA,
    };
    let check = || -> Result<(), u64> {
        // _start 已验证块头与 totalsize。主信息页余下部分和实际扩展末页必须清零。
        let boot = unsafe { &*(USER_BOOT_INFO_VA as *const exo_abi::UserBootInfo) };
        for (base, size) in [
            (USER_BOOT_INFO_VA, boot.size as u64),
            (USER_BOOT_INFO_EXTRA_VA, boot.extraLen),
        ] {
            let padding = size.next_multiple_of(PAGE_SIZE) - size;
            // 两个映射都按页向上取整且只读，检查范围不越过已映射的末页。
            let tail = unsafe {
                core::slice::from_raw_parts((base + size) as *const u8, padding as usize)
            };
            if tail.iter().any(|byte| *byte != 0) {
                return Err(0x17b);
            }
        }
        // 初始 VSpace 的句柄包含槽 0 和代数 1。即使本次未用到最后一页，也要拒绝覆盖。
        let initial = exo_abi::VSpaceHandle(0x1_0000_0001);
        let frame = crate::memory::Frame::allocate(1, 1)?;
        let rights = exo_abi::FRAME_RIGHT_WRITE | exo_abi::FRAME_RIGHT_READ;
        for va in [
            USER_BOOT_INFO_VA,
            USER_BOOT_INFO_EXTRA_VA,
            USER_BOOT_INFO_END - PAGE_SIZE,
        ] {
            // x0=已授权 UART PA，x1=一页，x2=页对齐目标 VA。EL1 因地址冲突拒绝映射。
            let uart_pa = info.uart.base & !(PAGE_SIZE - 1);
            if crate::runtime::map_mmio(uart_pa, PAGE_SIZE, va) != Err(5) {
                return Err(0x171);
            }
            // DMA 在分配连续物理页之前就应失败，不得建立设备可访问的缓冲区。
            if crate::runtime::dma_alloc(PAGE_SIZE as usize, PAGE_SIZE as usize, va)
                != Err(u64::MAX)
            {
                return Err(0x17c);
            }
            if crate::runtime::frame_map_to(frame.raw_handle(), initial, 0, 1, va, rights)
                != Err(exo_abi::SYS_ERR_CONFLICT)
            {
                return Err(0x172);
            }
        }
        // 保留区采用半开区间，紧邻末端的第一页应可正常映射并撤销。
        let mapping = crate::runtime::frame_map_to(
            frame.raw_handle(),
            initial,
            0,
            1,
            USER_BOOT_INFO_END,
            rights,
        )?;
        crate::runtime::frame_unmap(mapping)?;
        frame.free()?;
        // DTB 内容从块头之后开始。重新读取魔数，确认上述操作没有改写原映射。
        let fdt = (USER_BOOT_INFO_EXTRA_VA + USER_BOOT_INFO_HEADER_SIZE) as *const u32;
        if u32::from_be(unsafe { fdt.read_volatile() }) != 0xd00d_feed {
            return Err(0x170);
        }
        // 用 Timer PPI 验证即使知道 INTID，也无法绑定内核专用中断。
        let notification = crate::notification::Notification::create()?;
        if notification.bind_irq(30, 1).is_ok() {
            return Err(0x173);
        }
        notification.destroy()?;
        Ok(())
    };
    if let Err(error) = check() {
        crate::runtime::exit(error);
    }
    crate::runtime::puts(b"[libos] DTB handoff + mapping protection passed\r\n");
}
