//! EL1 物理页池。启动时从可恒等访问的 Conventional RAM 中留出位图空间。
//! 每个可分配的 4 KiB 页对应一位，0 为空闲，1 为已分配。页表映射由 MMU 模块管理。

use exo_abi::PAGE_SIZE;

const WORD_BITS: u64 = u64::BITS as u64;

/// 每段连续物理 RAM 对应一段位图。碎片化只改变位值，不增加描述符。
#[repr(C)]
struct Region {
    base_pfn: u64,
    pages: u64,
    word_offset: usize,
    // 此位置之前的完整位图字都已分配。归还低地址页时同步回退。
    first_word: usize,
}

/// 在 [start, end) 物理页区间内，逐字生成位图索引和掩码。索引相对本段。
fn masks(start: u64, end: u64) -> impl Iterator<Item = (usize, u64)> {
    (start / WORD_BITS..end.div_ceil(WORD_BITS)).map(move |word| {
        let base = word * WORD_BITS;
        let low = start.saturating_sub(base);
        let high = (end - base).min(WORD_BITS);
        (
            word as usize,
            (u64::MAX << low) & (u64::MAX >> (WORD_BITS - high)),
        )
    })
}

impl Region {
    fn allocate(&mut self, words: &mut [u64], count: u64, alignment: u64) -> Option<u64> {
        let mut start = self.first_word as u64 * WORD_BITS;
        loop {
            // 对齐物理页号，即使本段基址本身不满足申请的对齐要求也能正确查找。
            let pfn = (self.base_pfn + start).checked_next_multiple_of(alignment)?;
            start = pfn - self.base_pfn;
            if start > self.pages || count > self.pages - start {
                return None;
            }
            let end = start + count;
            if let Some((word, occupied)) = masks(start, end)
                .map(|(word, mask)| (word, words[word] & mask))
                .find(|&(_, occupied)| occupied != 0)
            {
                // 跨过冲突的占用位。更早的候选起点也无法容纳这次连续申请。
                start = word as u64 * WORD_BITS + (u64::BITS - occupied.leading_zeros()) as u64;
                // 单页申请命中整段已用页时，直接跳到本字内下一个空闲位或字尾。
                let next_bit = start % WORD_BITS;
                if next_bit != 0 {
                    start += (words[word] >> next_bit).trailing_ones() as u64;
                }
                continue;
            }
            for (word, mask) in masks(start, end) {
                words[word] |= mask;
            }
            while words.get(self.first_word) == Some(&u64::MAX) {
                self.first_word += 1;
            }
            return Some(pfn * PAGE_SIZE);
        }
    }
}

struct PhysicalAllocator {
    regions: &'static mut [Region],
    words: &'static mut [u64],
    free: u64,
}

/// 合并连续的固件描述符，允许一次连续申请跨过同类描述符的边界。
fn contiguous(spans: impl Iterator<Item = (u64, u64)>) -> impl Iterator<Item = (u64, u64)> {
    let mut spans = spans.peekable();
    core::iter::from_fn(move || {
        let (start, mut end) = spans.next()?;
        while let Some((_, next_end)) = spans.next_if(|&(next, _)| next == end) {
            end = next_end;
        }
        Some((start, end))
    })
}

impl PhysicalAllocator {
    /// 调用方提供有序、互不重叠、页对齐且可直接写入的空闲物理范围。
    /// 最大区段的末尾由本分配器永久独占，保存区段描述符及位图。
    unsafe fn from_spans(spans: impl Iterator<Item = (u64, u64)> + Clone) -> Self {
        let mut previous_end = 0;
        let mut largest = (0, 0);
        let mut region_count = 0;
        let mut word_count = 0;
        for (start, end) in contiguous(spans.clone()) {
            assert!(previous_end <= start && start < end);
            assert!(start % PAGE_SIZE == 0 && end % PAGE_SIZE == 0);
            previous_end = end;
            region_count += 1;
            word_count += ((end - start) / PAGE_SIZE).div_ceil(WORD_BITS) as usize;
            if end - start > largest.1 - largest.0 {
                largest = (start, end);
            }
        }
        let header_bytes = region_count * core::mem::size_of::<Region>();
        let bytes = (header_bytes + word_count * core::mem::size_of::<u64>()) as u64;
        let reserved = bytes.next_multiple_of(PAGE_SIZE);
        assert!(
            reserved > 0 && reserved <= largest.1 - largest.0,
            "no RAM for page bitmap"
        );
        let storage = largest.1 - reserved;
        // 安全前提：启动核独占这段恒等映射 RAM。先初始化，再借出两段无重叠的切片；
        // 下方从物理页池中扣除整个保留区，使这些引用在后续页表切换后仍然有效。
        let (regions, words) = unsafe {
            core::ptr::write_bytes(storage as *mut u8, 0, reserved as usize);
            (
                core::slice::from_raw_parts_mut(storage as *mut Region, region_count),
                core::slice::from_raw_parts_mut(
                    (storage as usize + header_bytes) as *mut u64,
                    word_count,
                ),
            )
        };
        let mut free = 0;
        let mut word_offset = 0;
        for (region, (start, end)) in regions.iter_mut().zip(contiguous(spans)) {
            let usable_end = if end == largest.1 { storage } else { end };
            let pages = (usable_end - start) / PAGE_SIZE;
            *region = Region {
                base_pfn: start / PAGE_SIZE,
                pages,
                word_offset,
                first_word: 0,
            };
            word_offset += pages.div_ceil(WORD_BITS) as usize;
            free += pages;
        }
        Self {
            regions,
            words,
            free,
        }
    }

    fn allocate(&mut self, count: u64, order: u32) -> Option<u64> {
        if count == 0 || count > self.free {
            return None;
        }
        let alignment = 1u64.checked_shl(order)?;
        alignment.checked_mul(PAGE_SIZE)?;
        for region in &mut *self.regions {
            let start = region.word_offset;
            let end = start + region.pages.div_ceil(WORD_BITS) as usize;
            if let Some(pa) = region.allocate(&mut self.words[start..end], count, alignment) {
                self.free -= count;
                return Some(pa);
            }
        }
        None
    }

    fn release(&mut self, pa: u64, count: u64) {
        if count == 0 {
            return;
        }
        assert_eq!(pa % PAGE_SIZE, 0, "unaligned free");
        let pfn = pa / PAGE_SIZE;
        let region = self
            .regions
            .iter_mut()
            .find(|r| pfn >= r.base_pfn && pfn - r.base_pfn < r.pages)
            .expect("free outside page pool");
        let start = pfn - region.base_pfn;
        assert!(
            count <= region.pages - start,
            "free crosses page pool boundary"
        );
        let end = start + count;
        let words = &mut self.words[region.word_offset..];
        assert!(
            masks(start, end).all(|(i, mask)| words[i] & mask == mask),
            "free of unallocated page"
        );
        for (i, mask) in masks(start, end) {
            words[i] &= !mask;
        }
        region.first_word = region.first_word.min((start / WORD_BITS) as usize);
        self.free += count;
    }
}

static ALLOCATOR: crate::sync::SpinLock<Option<PhysicalAllocator>> =
    crate::sync::SpinLock::new(None);

/// QEMU 实验读取内核保留的 Region 描述符数组，供 monitor 按 repr(C) 布局复核。
#[cfg(feature = "boot-memory-lab")]
pub(super) fn lab_regions() -> (u64, usize) {
    let guard = ALLOCATOR.lock();
    let regions = &guard.as_ref().expect("page pool not initialized").regions;
    (regions.as_ptr() as u64, regions.len())
}

/// CPU0 独占页池时取样，给出候选页、对应位图字地址和该页的单比特掩码。
#[cfg(feature = "boot-memory-lab")]
pub(super) fn lab_free_page() -> Option<(u64, u64, u64)> {
    let guard = ALLOCATOR.lock();
    let pool = guard.as_ref()?;
    for region in pool.regions.iter() {
        for i in region.first_word..region.pages.div_ceil(WORD_BITS) as usize {
            let word = &pool.words[region.word_offset + i];
            let bit = word.trailing_ones() as u64;
            let index = i as u64 * WORD_BITS + bit;
            if bit < WORD_BITS && index < region.pages {
                return Some((
                    (region.base_pfn + index) * PAGE_SIZE,
                    word as *const u64 as u64,
                    1 << bit,
                ));
            }
        }
    }
    None
}

/// CPU0 在启用新页表前初始化页池。调用者须保证各段可恒等访问且所有权已移交。
pub unsafe fn initialize(spans: impl Iterator<Item = (u64, u64)> + Clone) {
    let mut slot = ALLOCATOR.lock();
    assert!(slot.is_none(), "page pool already initialized");
    // 安全前提同本函数；锁阻止其他 CPU 在位图就绪前访问它。
    *slot = Some(unsafe { PhysicalAllocator::from_spans(spans) });
}

/// 分配一个 4 KiB 物理页，返回物理地址。
pub fn alloc_page() -> Option<u64> {
    alloc_pages(1)
}

/// 分配连续的 n 个 4 KiB 物理页，返回物理首地址。
pub fn alloc_pages(n: u64) -> Option<u64> {
    alloc_pages_aligned(n, 0)
}

/// 分配连续的 n 页，首地址按 2^align_order 个 4 KiB 页对齐。
pub fn alloc_pages_aligned(n: u64, align_order: u32) -> Option<u64> {
    ALLOCATOR.lock().as_mut()?.allocate(n, align_order)
}

/// 调用者须持有这些页的所有权，并先撤销仍可被用户或设备访问的映射。
pub fn free_pages(paddr: u64, pages: u64) {
    ALLOCATOR
        .lock()
        .as_mut()
        .expect("page pool not initialized")
        .release(paddr, pages);
}

pub fn free_page(paddr: u64) {
    free_pages(paddr, 1);
}

pub fn free_pages_total() -> u64 {
    ALLOCATOR.lock().as_ref().map_or(0, |pool| pool.free)
}
