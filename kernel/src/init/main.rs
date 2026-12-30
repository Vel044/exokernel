//! EL1 外核启动。从设备树取得内存图，初始化内存和平台，准备初始任务，再进入 EL0。

use crate::boot::{efi, handoff::EfiMemoryMap, head};
use crate::config::{PAGE_SIZE, USER_BOOT_INFO_VA, USER_STACK_PAGES, USER_STACK_TOP};
use crate::memory::identity;
use crate::resources::PlatformResources;
use crate::uart;

// 构建时将 libOS ELF 嵌入 EFI 镜像，EL1 从内存中加载。
static LIBOS_ELF: &[u8] = include_bytes!("../../../libos/libos.elf");

/// 主核汇编已开启临时恒等映射。x20 和 x21 按 C 调用约定转入 x0 和 x1。
#[no_mangle]
pub extern "C" fn start_kernel(boot_mode: u64, fdt_addr: u64) -> ! {
    crate::arch::aarch64::cpu::set_id(0);
    let vbar = crate::vectors::install_el1();
    assert!(matches!(
        boot_mode as u32,
        head::BOOT_CPU_MODE_EL1 | head::BOOT_CPU_MODE_EL2
    ));
    let platform = &crate::resources::PLATFORM;
    uart::puts("[exo] EL1 boot_mode=");
    uart::hex(boot_mode);
    uart::puts(" init_idmap=");
    uart::hex(mrs!("ttbr0_el1"));
    uart::puts("\r\n");

    // EFI 在退出服务前完成设备树及内存图交接，源数据保留在 LoaderData 中。
    let (fdt_size, map) = unsafe { head::early_map_kernel(fdt_addr) };
    uart::puts("[exo] EFI system table=");
    uart::hex(map.system_table);
    uart::puts(" mmap=");
    uart::hex(map.map_addr);
    uart::puts(" size=");
    uart::hex(map.map_size as u64);
    uart::puts(" stride=");
    uart::hex(map.desc_size as u64);
    uart::puts(" version=");
    uart::hex(map.desc_ver as u64);
    uart::puts("\r\n");
    let (base, size) = efi::image_range();
    let elf = LIBOS_ELF.as_ptr() as u64;
    assert!(base <= elf && elf + LIBOS_ELF.len() as u64 <= base + size);
    let root = init_el1_memory(&map, fdt_addr, fdt_size);
    init_el1_platform(root, fdt_addr, fdt_size, vbar, platform);
    let libos_entry = install_initial_libos(root, fdt_addr, fdt_size, platform);
    start_secondary_cpus_and_scheduler(root, boot_mode, platform);

    uart::puts("[exo] enter EL0 libOS...\r\n");
    crate::trap::enter_el0(libos_entry, USER_STACK_TOP, USER_BOOT_INFO_VA)
}

/// 从 EFI 内存图建立物理页池，再用正式根替换启动临时根。
fn init_el1_memory(map: &EfiMemoryMap, fdt_addr: u64, fdt_size: usize) -> u64 {
    let stack_pointer: u64;
    // 读取当前 SP，确认正式页表也会覆盖正在使用的启动栈。
    unsafe { core::arch::asm!("mov {}, sp", out(reg) stack_pointer, options(nomem, nostack)) };
    let _root_sample = identity::initialize(map, fdt_addr, fdt_size, stack_pointer);

    // 分配一张 4 KiB 的 L1 根表，再填入 RAM 和设备映射。
    let root = crate::mmu::try_create_table().expect("no memory for EL1 root table");
    #[cfg(feature = "boot-memory-lab")]
    crate::memory::boot_lab::root_created(_root_sample, root);
    identity::populate(root).expect("cannot build EL1 identity map");
    #[cfg(feature = "boot-memory-lab")]
    crate::memory::boot_lab::root_filled(root);

    // 将根表地址写入 TTBR0_EL1，启用新页表。
    crate::mmu::activate(root);
    #[cfg(feature = "boot-memory-lab")]
    crate::memory::boot_lab::activated(root);
    root
}

/// 初始化 EL1 的 UART、GIC 和初始 VSpace，并登记平台设备的授权范围。
fn init_el1_platform(
    root: u64,
    fdt_addr: u64,
    fdt_size: usize,
    vbar: u64,
    platform: &PlatformResources,
) {
    // 平台配置规定设备访问授权，EL0 根据 DTB 发现设备时仍受这些授权约束。
    crate::arch::aarch64::smp::set_cpu_count(platform.cpus.count);
    // UART 按平台物理地址建立的 Device 映射已随 EL1 根页表生效。
    uart::init(platform.uart_pa);

    uart::puts("\r\n*** [exo] EL1 kernel alive ***\r\n");
    uart::puts("[exo] VBAR_EL1=");
    uart::hex(vbar);
    uart::puts("\r\n");

    uart::puts("[exo] EL1 mem ready, free=");
    uart::hex(crate::mem::free_pages_total() * 4);
    uart::puts(" KB\r\n");

    uart::puts("[exo] final DTB for EL0: pa=");
    uart::hex(fdt_addr);
    uart::puts(" size=");
    uart::hex(fdt_size as u64);
    uart::puts("\r\n");

    // 初始化 GICv2 并登记初始 VSpace。EL0 只能通过 IPC 或系统调用访问 GIC。
    init_gic_and_vspace(root, platform);

    // 注册平台授予的设备窗口。GIC 等 EL1 专用区域始终优先拒绝。
    assert!(platform.mmio.len() <= crate::task::MAX_MMIO_GRANTS);
    assert!(platform.irqs.len() <= crate::task::MAX_IRQ_GRANTS);
    for grant in platform.mmio {
        crate::protect::register(grant.base, grant.size);
    }
}

/// 初始化 GICv2 后，将启动根页表登记为初始 VSpace。
fn init_gic_and_vspace(root: u64, platform: &PlatformResources) {
    let gicd_pa = platform.gicd_pa;
    let gicc_pa = platform.gicc_pa;
    // GICD/GICC 按平台物理地址建立的 Device 映射已随 EL1 根页表生效。
    crate::gic::init(gicd_pa, gicc_pa);

    // GIC 只能由 EL1 操作。deny 表优先于平台 MMIO 授权。
    crate::protect::deny(gicd_pa, 0x10000);
    crate::protect::deny(gicc_pa, 0x10000);

    // 登记初始 VSpace，后续独立 VSpace 使用相同的 EL1 映射布局。
    crate::vspace::initialize(root);
}

/// 加载初始 libOS，准备用户映射并登记任务、IPC 和线程，返回 ELF 入口虚拟地址。
fn install_initial_libos(
    root: u64,
    fdt_addr: u64,
    fdt_size: usize,
    platform: &PlatformResources,
) -> u64 {
    // 扩展块长度包含头，DTB 长度仅含最终 totalsize。实验仍单独观测主信息页的分配。
    let header = exo_abi::UserBootInfoHeader::for_fdt(fdt_size).expect("invalid FDT size");
    // ELF loader 按 PT_LOAD 的 R/W/X 权限分别分配并映射用户段。
    let loaded = crate::elf::load(root, LIBOS_ELF).expect("failed to load EL0 ELF");
    let stack_paddr = crate::mem::alloc_pages(USER_STACK_PAGES).expect("no mem for EL0 stack");
    #[cfg(feature = "boot-memory-lab")]
    let sample = crate::memory::boot_lab::before_user_boot_info(root);
    let user_boot_info_pa = crate::mem::alloc_page().expect("no mem for UserBootInfo");
    #[cfg(feature = "boot-memory-lab")]
    crate::memory::boot_lab::after_user_boot_info(sample, root, user_boot_info_pa);
    let extra_pages = header.len.div_ceil(PAGE_SIZE);
    let extra = crate::task::OwnedPages {
        va: exo_abi::USER_BOOT_INFO_EXTRA_VA,
        pa: crate::mem::alloc_pages(extra_pages).expect("no mem for FDT block"),
        pages: extra_pages,
    };
    let initial_ipc_pa = crate::mem::alloc_page().expect("no mem for initial IPC buffer");

    // 分配器返回的独占页已恒等映射。交接源位于保留的 LoaderData，与任务页不重叠。
    // 先清零用户可见页，防止主信息页和扩展区尾页泄露上一位所有者的数据。
    unsafe {
        core::ptr::write_bytes(
            stack_paddr as *mut u8,
            0,
            (USER_STACK_PAGES * PAGE_SIZE) as usize,
        );
        core::ptr::write_bytes(initial_ipc_pa as *mut u8, 0, PAGE_SIZE as usize);
        core::ptr::write_bytes(user_boot_info_pa as *mut u8, 0, PAGE_SIZE as usize);
        (user_boot_info_pa as *mut exo_abi::UserBootInfo).write(exo_abi::UserBootInfo::new(
            platform.cpus.count as u32,
            header.len,
        ));
        core::ptr::write_bytes(extra.pa as *mut u8, 0, (extra.pages * PAGE_SIZE) as usize);
        let block = extra.pa as *mut exo_abi::UserBootInfoHeader;
        block.write(header);
        // 等价于 memcpy。完整保留 /chosen，树中引用的 EFI 表和内存图仍由 EL1 持有。
        core::ptr::copy_nonoverlapping(fdt_addr as *const u8, block.add(1).cast::<u8>(), fdt_size);
    }

    uart::puts("[exo] EL0 libOS pa=");
    uart::hex(loaded.segments[0].pa);
    uart::puts(" entry=");
    uart::hex(loaded.entry);
    uart::puts(" stack_pa=");
    uart::hex(stack_paddr);
    uart::puts(" stack_va=");
    uart::hex(USER_STACK_TOP);
    uart::puts(" segments=");
    uart::hex(loaded.segment_count as u64);
    uart::puts("\r\n");

    // 在已启用的根页表中补上初始任务的栈和交接数据映射。
    complete_el1_stage1(root, stack_paddr, user_boot_info_pa, extra, initial_ipc_pa);
    uart::puts("[exo] EL1 stage-1 root=");
    uart::hex(root);
    uart::puts("\r\n");

    // 任务拥有主信息页和扩展副本，退出时只回收这两块交接内存，保留 EFI 源树。
    crate::task::install(
        &loaded.segments[..loaded.segment_count],
        stack_paddr,
        user_boot_info_pa,
        extra,
        platform.mmio,
        platform.irqs,
    );
    crate::ipc::init();
    crate::thread::install_initial(loaded.entry, USER_STACK_TOP, initial_ipc_pa);

    loaded.entry
}

/// 共享页表、GIC 和任务对象就绪后，启动辅助核与 CPU0 的调度定时器。
fn start_secondary_cpus_and_scheduler(root: u64, boot_mode: u64, platform: &PlatformResources) {
    // 固件在 EL1 交付时用 HVC 和虚拟定时器。在 EL2 交付时用 SMC 和物理定时器。
    let psci_hvc = boot_mode as u32 == head::BOOT_CPU_MODE_EL1;
    let timer_intid = if psci_hvc {
        platform.virtual_timer_intid
    } else {
        platform.physical_timer_intid
    };
    if !crate::arch::aarch64::smp::boot_secondaries(&platform.cpus, root, timer_intid, psci_hvc) {
        uart::puts("[exo] SMP startup failed: all four PSCI CPUs are required\r\n");
        loop {
            // 四核启动失败后停在 EL1，用 WFE 等待事件以避免空转。
            unsafe { core::arch::asm!("wfe", options(nomem, nostack)) };
        }
    }
    uart::puts("[exo] SMP online mask=");
    uart::hex(crate::arch::aarch64::smp::online_mask());
    uart::puts(" cpu_count=");
    uart::hex(crate::arch::aarch64::smp::cpu_count() as u64);
    uart::puts("\r\n");

    // 等辅助核上线后再启动 CPU0 的 1 ms 抢占定时器，避免干扰启动握手。
    crate::scheduler::init(timer_intid, psci_hvc);
}

fn complete_el1_stage1(
    root: u64,
    stack_paddr: u64,
    user_boot_info_pa: u64,
    extra: crate::task::OwnedPages,
    initial_ipc_pa: u64,
) {
    // 两段物理内存独立分配，在 EL0 虚拟地址上连续，均只读且不可执行。
    // 扩展区只映射实际使用的页，其余保留地址不建 PTE。
    crate::mmu::map_checked(
        root,
        USER_BOOT_INFO_VA,
        user_boot_info_pa,
        crate::mmu::MMU_USER_RO,
        1,
    )
    .expect("cannot map UserBootInfo");
    crate::mmu::map_checked(
        root,
        extra.va,
        extra.pa,
        crate::mmu::MMU_USER_RO,
        extra.pages,
    )
    .expect("cannot map FDT block");

    // 映射 EL0 栈:
    //
    //   EL0 VA [USER_STACK_TOP - USER_STACK_PAGES*4K, USER_STACK_TOP)
    //       -> PA [stack_paddr, stack_paddr + USER_STACK_PAGES*4K)
    //
    // 栈向低地址增长, SP_EL0 初始放在 USER_STACK_TOP。
    // MMU_USER_RW 允许 EL0 读写, 但不允许执行。
    crate::mmu::map(
        root,
        USER_STACK_TOP - USER_STACK_PAGES * 4096,
        stack_paddr,
        crate::mmu::MMU_USER_RW,
        USER_STACK_PAGES,
    );

    // 初始线程的 IPC Buffer 位于固定线程 IPC arena；新线程由
    // SYS_THREAD_CREATE 使用同一布局单独映射自己的页面。
    crate::mmu::map(
        root,
        exo_abi::THREAD_IPC_BUFFER_BASE,
        initial_ipc_pa,
        crate::mmu::MMU_USER_RW,
        1,
    );
    // complete_el1_stage1 在页表已经激活后补充用户映射。确保页表写入对
    // 硬件 page-table walker 可见，并清掉此前可能缓存的无效翻译。
    crate::mmu::flush_el1_tlb();
}
