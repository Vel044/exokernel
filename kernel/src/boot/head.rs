//! 主核从 EFI 到 EL1 的过渡。临时页表和启动栈在镜像内预留，不调用固件或物理页分配器。
//! 启动汇编只依赖镜像和平台串口，EL1 开启翻译后再按顺序映射设备树、内存图与可用 RAM。

use super::{efi, handoff};
use crate::{mmu, resources};
use core::ptr::addr_of_mut;
use exo_abi::PAGE_SIZE;

pub(crate) const BOOT_CPU_MODE_EL1: u32 = 0xe11;
pub(crate) const BOOT_CPU_MODE_EL2: u32 = 0xe12;
const STACK_PAGES: usize = 32;
const BLOCK: u64 = 1 << 21;
const VA_LIMIT: u64 = 1 << 39;
// 每个用到的 1 GiB 窗口占一页，允许稀疏布局。超过预算立即中止，避免越界写表。
const L2_TABLES: usize = 64;

#[repr(C, align(4096))]
struct EarlyTables {
    // 第 0 页是 L1 根，其余页按需用作 L2。物理地址等于当前虚拟地址。
    pages: [[u64; 512]; L2_TABLES + 1],
    next: usize,
}

#[no_mangle]
static mut init_idmap_pg_dir: EarlyTables = EarlyTables {
    pages: [[0; 512]; L2_TABLES + 1],
    next: 1,
};

#[repr(align(16))]
struct Stack {
    _bytes: [u8; STACK_PAGES * PAGE_SIZE as usize],
}
#[no_mangle]
static mut early_init_stack: Stack = Stack {
    _bytes: [0; STACK_PAGES * PAGE_SIZE as usize],
};
#[no_mangle]
static mut boot_args: [u64; 4] = [0; 4];

extern "C" {
    /// EBS 已成功，x0 是页对齐的最终 DTB 物理地址，保留参数均为零。
    pub(crate) fn primary_entry(fdt_addr: u64, x1: u64, x2: u64, x3: u64) -> !;
    static vector_table_el2: u8;
}

core::arch::global_asm!(
    include_str!("head.S"),
    stack_pages = const STACK_PAGES,
    mode_el1 = const BOOT_CPU_MODE_EL1,
    mode_el2 = const BOOT_CPU_MODE_EL2,
    tcr = const mmu::TCR_EL1,
    mair = const mmu::MAIR_EL1,
    sctlr = const mmu::SCTLR_EL1,
    start_kernel = sym crate::init::start_kernel,
);

impl EarlyTables {
    /// 仅在主核引导时填充空槽。已发布的有效表项不再改变，禁止 RAM 和设备属性相互覆盖。
    fn map(&mut self, pa: u64, size: u64, flags: u64) {
        let end = pa.checked_add(size).expect("early map overflow");
        assert!(size != 0 && end <= VA_LIMIT, "early map outside TTBR0");
        let mut block = pa & !(BLOCK - 1);
        let root = self.pages.as_ptr() as u64;
        while block < end {
            let l1 = (block >> 30) as usize;
            let l2 = ((block >> 21) & 511) as usize;
            let desc = self.pages[0][l1];
            let index = if desc == 0 {
                assert!(self.next <= L2_TABLES, "early L2 tables exhausted");
                let index = self.next;
                self.next += 1;
                // 镜像中的下级页已清零，只有启动核可写。发布表描述符之前保证清零可见。
                unsafe {
                    core::arch::asm!("dsb ishst", options(nostack));
                    core::ptr::write_volatile(
                        &mut self.pages[0][l1],
                        (root + index as u64 * PAGE_SIZE) | 3,
                    );
                }
                index
            } else {
                (((desc & !3) - root) / PAGE_SIZE) as usize
            };
            let entry = &mut self.pages[index][l2];
            let value = block | flags | 1;
            if *entry == 0 {
                // 硬件可并行查表，按一个自然对齐的 64 位描述符提交。
                unsafe { core::ptr::write_volatile(entry, value) };
            } else {
                assert_eq!(*entry, value, "conflicting early memory types");
            }
            block += BLOCK;
        }
    }
}

/// 由 primary_entry 在原异常级调用，返回需要维护缓存的镜像区间。
#[repr(C)]
pub struct ImageRange {
    base: u64,
    end: u64,
}

#[no_mangle]
extern "C" fn __pi_create_init_idmap() -> ImageRange {
    let (base, size) = efi::image_range();
    let end = base.checked_add(size).expect("bad PE range");
    // 启动核独占临时表，异常向量由汇编导出，所有对象都必须在镜像内。
    let tables = unsafe { &mut *addr_of_mut!(init_idmap_pg_dir) };
    for (addr, bytes) in [
        (
            tables as *const _ as u64,
            core::mem::size_of::<EarlyTables>(),
        ),
        (
            addr_of_mut!(early_init_stack) as u64,
            core::mem::size_of::<Stack>(),
        ),
        (core::ptr::addr_of!(vector_table_el2) as u64, 2048),
        (
            core::ptr::addr_of!(crate::vectors::vector_table_el1) as u64,
            2048,
        ),
        (crate::init::start_kernel as *const () as u64, 4),
    ] {
        assert!(
            base <= addr && addr + bytes as u64 <= end,
            "early object outside PE"
        );
    }
    tables.map(base, size, mmu::MMU_KERNEL);
    tables.map(resources::PLATFORM.uart_pa, PAGE_SIZE, mmu::MMU_DEV);
    ImageRange { base, end }
}

/// EL1 临时表只增加映射。使表项对硬件可见并完成上下文同步后才解引用新地址。
pub(crate) unsafe fn map_ram(pa: u64, size: u64) {
    // 安全前提：尚未启动辅助核，当前根仍为 init_idmap_pg_dir，区间来自 EFI 交接。
    unsafe {
        (*addr_of_mut!(init_idmap_pg_dir)).map(pa, size, mmu::MMU_KERNEL);
        core::arch::asm!("dsb ishst", "isb", options(nostack));
    }
}

/// 在第一次访问前映射整个 EFI 为 FDT 保留的区域，再由 /chosen 找到独立的内存图。
pub(crate) unsafe fn early_map_kernel(fdt_addr: u64) -> (usize, handoff::EfiMemoryMap) {
    assert!(fdt_addr != 0 && fdt_addr % PAGE_SIZE == 0);
    // 安全前提：EFI 已为最终树独占分配 2 MiB，原地写入的物理地址在 EBS 后保持有效。
    unsafe { map_ram(fdt_addr, exo_abi::USER_DTB_MAX_SIZE) };
    let (size, map) = unsafe { handoff::read_fdt(fdt_addr) }.expect("invalid EFI /chosen");
    // 保留池分配的页内偏移。向下对齐只发生在页表项计算时。
    unsafe { map_ram(map.map_addr, map.map_size as u64) };
    (size, map)
}
