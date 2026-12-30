//! 根据 UEFI 交接的 RAM 范围建立所有 VSpace 共用的 EL1 恒等映射。

use crate::boot::{efi, handoff::EfiMemoryMap, head};
use crate::{mem, mmu, resources};
use exo_abi::{FRAME_ARENA_BASE, LIBOS_HEAP_END, PAGE_SIZE, USER_BASE, USER_WINDOW_END};
use uefi_raw::table::boot::{MemoryDescriptor, MemoryType};

// TTBR0_EL1 使用低 39 位 VA。只登记能够凭物理地址直接访问的页，
// 并留出 EL0 启动窗口、Frame、线程栈、IPC 和 libOS 堆窗口。
const IDENTITY_LIMIT: u64 = 1 << 39;
const IDENTITY_WINDOWS: [(u64, u64); 3] = [
    (PAGE_SIZE, USER_BASE),
    (USER_WINDOW_END, FRAME_ARENA_BASE),
    (LIBOS_HEAP_END, IDENTITY_LIMIT),
];

/// EL1 自用的有序半开区间集合。原始 UEFI 内存图保持不变，连续描述符合并。
#[derive(Clone, Copy)]
struct Ranges {
    spans: [(u64, u64); 128],
    count: usize,
}

impl Ranges {
    fn new() -> Self {
        Self {
            spans: [(0, 0); 128],
            count: 0,
        }
    }

    fn iter(&self) -> impl Iterator<Item = (u64, u64)> + Clone + '_ {
        self.spans[..self.count].iter().copied()
    }

    fn insert(&mut self, start: u64, end: u64) {
        let i = self.spans[..self.count].partition_point(|&(base, _)| base < start);
        assert!(
            i == 0 || self.spans[i - 1].1 <= start,
            "overlapping EFI RAM"
        );
        assert!(
            i == self.count || end <= self.spans[i].0,
            "overlapping EFI RAM"
        );
        match (
            i > 0 && self.spans[i - 1].1 == start,
            i < self.count && end == self.spans[i].0,
        ) {
            (true, true) => {
                self.spans[i - 1].1 = self.spans[i].1;
                self.spans.copy_within(i + 1..self.count, i);
                self.count -= 1;
            }
            (true, false) => self.spans[i - 1].1 = end,
            (false, true) => self.spans[i].0 = start,
            (false, false) => {
                assert!(
                    self.count < self.spans.len(),
                    "too many disjoint EFI RAM ranges"
                );
                self.spans.copy_within(i..self.count, i + 1);
                self.spans[i] = (start, end);
                self.count += 1;
            }
        }
    }
}

/// 按固件提供的步长读取每个描述符的标准前缀。内存图可能起始于页中，尾部也可能跨页。
unsafe fn efi_memory_map(map: &EfiMemoryMap) -> (Ranges, Ranges) {
    assert_eq!(map.desc_ver, MemoryDescriptor::VERSION);
    assert!(map.desc_size >= core::mem::size_of::<MemoryDescriptor>());
    assert!(map.map_size != 0 && map.map_size % map.desc_size == 0);
    let mut ram = Ranges::new();
    let mut free = Ranges::new();
    for offset in (0..map.map_size).step_by(map.desc_size) {
        // 安全前提：EFI 已退出，整个 map 区间由临时表覆盖。按原始地址读取，不丢弃页内偏移。
        let d =
            unsafe { ((map.map_addr + offset as u64) as *const MemoryDescriptor).read_unaligned() };
        if d.page_count == 0
            || !matches!(
                d.ty,
                MemoryType::CONVENTIONAL
                    | MemoryType::LOADER_CODE
                    | MemoryType::LOADER_DATA
                    | MemoryType::BOOT_SERVICES_CODE
                    | MemoryType::BOOT_SERVICES_DATA
            )
        {
            continue;
        }
        let start = d.phys_start;
        assert_eq!(start % PAGE_SIZE, 0);
        let bytes = d
            .page_count
            .checked_mul(PAGE_SIZE)
            .expect("invalid EFI page count");
        let end = start.checked_add(bytes).expect("EFI range overflow");
        ram.insert(start, end);
        if d.ty == MemoryType::CONVENTIONAL {
            free.insert(start, end);
        }
    }
    (ram, free)
}

#[derive(Clone, Copy)]
struct KernelIdentity {
    ram: Ranges,
    // GOP 帧缓冲若落在 RAM 中，也需要排除普通内存映射和物理页分配。
    framebuffer: Option<(u64, u64)>,
}

// CPU0 启动时发布一次，随后 VSpace 创建读取同一份布局。
static LAYOUT: crate::sync::SpinLock<Option<KernelIdentity>> = crate::sync::SpinLock::new(None);

fn identity_spans(start: u64, end: u64) -> impl Iterator<Item = (u64, u64)> + Clone {
    IDENTITY_WINDOWS
        .into_iter()
        .map(move |(low, high)| (start.max(low), end.min(high)))
        .filter(|&(low, high)| low < high)
}

impl KernelIdentity {
    fn ram_spans(&self, start: u64, end: u64) -> impl Iterator<Item = (u64, u64)> + Clone {
        let (fb_start, fb_end) = self.framebuffer.unwrap_or((end, end));
        identity_spans(start, end).flat_map(move |(low, high)| {
            [(low, high.min(fb_start)), (low.max(fb_end), high)]
                .into_iter()
                .filter(|&(lo, hi)| lo < hi)
        })
    }

    fn covers(&self, start: u64, size: u64) -> bool {
        size != 0
            && start.checked_add(size).is_some_and(|end| {
                self.ram.iter().any(|(base, limit)| {
                    self.ram_spans(base, limit)
                        .any(|(lo, hi)| lo <= start && end <= hi)
                })
            })
    }
}

#[cfg(feature = "boot-memory-lab")]
type BitmapSample = crate::memory::boot_lab::Sample;
#[cfg(not(feature = "boot-memory-lab"))]
type BitmapSample = ();

/// 用相同的恒等映射边界登记空闲页，并确认交接对象切换页表后仍可访问。
pub fn initialize(
    map: &EfiMemoryMap,
    fdt_addr: u64,
    fdt_size: usize,
    stack_pointer: u64,
) -> BitmapSample {
    // 安全前提：early_map_kernel 已映射最终内存图。只有主核在执行，固件不再写入。
    let (ram, free) = unsafe { efi_memory_map(map) };
    let framebuffer = efi::framebuffer().and_then(|(base, size)| {
        let end = base.checked_add(size).expect("invalid GOP range");
        (base < IDENTITY_LIMIT).then(|| {
            (
                base & !(PAGE_SIZE - 1),
                end.min(IDENTITY_LIMIT).next_multiple_of(PAGE_SIZE),
            )
        })
    });
    let layout = KernelIdentity { ram, framebuffer };
    let (image_base, image_size) = efi::image_range();
    for (base, size) in [
        (image_base, image_size),
        (stack_pointer, 1),
        (fdt_addr, fdt_size as u64),
        (map.map_addr, map.map_size as u64),
    ] {
        assert!(layout.covers(base, size), "handoff outside EL1 RAM map");
        assert!(
            !free.iter().any(|(lo, hi)| lo < base + size && base < hi),
            "handoff overlaps EFI conventional pages"
        );
    }

    let free_spans = free.iter().flat_map(|(lo, hi)| layout.ram_spans(lo, hi));
    // 先映射分配器会访问的所有页，包括最大空闲段尾部的位图和新页表本身。
    for (start, end) in free_spans.clone() {
        // 主核独占临时根，区间来自不含用户窗口及帧缓冲的 Conventional RAM。
        unsafe { head::map_ram(start, end - start) };
    }
    // 安全前提：全部区间已排序、互不重叠并在两张表上保持恒等映射。
    unsafe { mem::initialize(free_spans) };
    *LAYOUT.lock() = Some(layout);
    #[cfg(feature = "boot-memory-lab")]
    crate::memory::boot_lab::bitmap_ready(free.count, ram.count, free.spans.as_ptr() as u64)
}

/// 在尚未激活的根上建立 EL1 普通内存和设备映射。失败由调用者回收整棵树。
pub fn populate(root: u64) -> Result<(), mmu::MapError> {
    let layout = LAYOUT.lock().expect("EL1 identity map not initialized");
    for (lo, hi) in layout.ram.iter() {
        for (start, end) in layout.ram_spans(lo, hi) {
            mmu::map_identity_range(root, start, end, mmu::MMU_KERNEL)?;
        }
    }

    let platform = &resources::PLATFORM;
    // 只映射内核驱动实际访问的寄存器页。GICC_DIR 位于 CPU interface 的第二页。
    for (base, pages) in [
        (platform.uart_pa, 1),
        (platform.gicd_pa, 1),
        (platform.gicc_pa, 2),
    ] {
        let end = base + pages * PAGE_SIZE;
        assert!(identity_spans(base, end).any(|span| span == (base, end)));
        mmu::map_identity_range(root, base, end, mmu::MMU_DEV)?;
    }
    if let Some((start, end)) = layout.framebuffer {
        // 可选的帧缓冲仅使用 TTBR0 中保留给 EL1 的地址。
        for (start, end) in identity_spans(start, end) {
            mmu::map_identity_range(root, start, end, mmu::MMU_DEV)?;
        }
    }
    Ok(())
}
