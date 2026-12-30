//! 宿主回归：用页对齐内存模拟 EL1 恒等映射，只替换需要特权指令的锁。
//! rustc --edition 2021 --test tests/physical_pages.rs -o /tmp/physical-pages-test
extern crate self as exo_abi;
pub const PAGE_SIZE: u64 = 4096;

mod sync {
    pub struct SpinLock<T>(std::sync::Mutex<T>);

    impl<T> SpinLock<T> {
        pub const fn new(value: T) -> Self {
            Self(std::sync::Mutex::new(value))
        }
        pub fn lock(&self) -> std::sync::MutexGuard<'_, T> {
            self.0.lock().unwrap()
        }
    }
}

#[path = "../kernel/src/memory/physical.rs"]
mod mem;

#[test]
fn fragmented_pool_reuses_pages_and_respects_physical_boundaries() {
    use std::alloc::{alloc_zeroed, Layout};
    let layout = Layout::from_size_align(384 * PAGE_SIZE as usize, 65536).unwrap();
    // 模拟物理内存在整个测试进程期间有效，位图从该区域中自行取得存储页。
    let base = unsafe { alloc_zeroed(layout) } as u64;
    assert_ne!(base, 0);
    let addr = |page: u64| base + page * PAGE_SIZE;
    let spans = [
        (addr(1), addr(81)),
        (addr(81), addr(258)),
        (addr(300), addr(370)),
    ];
    unsafe { mem::initialize(spans.into_iter()) };
    // 最大段末尾的第 257 页存位图，第 258 到 299 页是洞。
    let total = 256 + 70;
    assert_eq!(mem::free_pages_total(), total);
    assert_eq!(mem::alloc_pages(257), None);
    assert_eq!(mem::alloc_pages(0), None);
    assert_eq!(mem::alloc_pages_aligned(1, 52), None);
    assert_eq!(mem::free_pages_total(), total);

    // 对齐的是实际 PA。连续申请跨过首段内部的固件描述符边界，也跨过位图字边界。
    assert_eq!(mem::alloc_pages_aligned(97, 4), Some(addr(16)));
    mem::free_pages(addr(16), 97);
    assert_eq!(mem::alloc_pages(256), Some(addr(1)));
    assert_eq!(mem::alloc_pages(70), Some(addr(300)));
    assert_eq!(mem::alloc_page(), None);

    // 128 段互不相邻的空闲页。连续申请失败后，所有单页仍能逐一取回。
    for page in (1..257).step_by(2) {
        mem::free_page(addr(page));
    }
    assert_eq!(mem::free_pages_total(), 128);
    assert_eq!(mem::alloc_pages(2), None);
    for page in (1..257).step_by(2) {
        assert_eq!(mem::alloc_page(), Some(addr(page)));
    }
    assert_eq!(mem::free_pages_total(), 0);
    mem::free_pages(addr(1), 256);
    mem::free_pages(addr(300), 70);

    // 与逐页参考模型逐次比较不同长度和对齐的申请、释放以及可用页数。
    let mut free = [false; 384];
    free[1..257].fill(true);
    free[300..370].fill(true);
    let mut live = Vec::new();
    let mut seed = 13579u32;
    for _ in 0..4000 {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        if seed % 3 == 0 && !live.is_empty() {
            let (page, count) = live.swap_remove(seed as usize % live.len());
            mem::free_pages(addr(page as u64), count as u64);
            free[page..page + count].fill(true);
        } else {
            let count = (seed as usize >> 16) % 80 + 1;
            let order = (seed >> 8) % 7;
            let expected = (0..=free.len() - count).find(|&page| {
                addr(page as u64) % (PAGE_SIZE << order) == 0
                    && free[page..page + count].iter().all(|&bit| bit)
            });
            assert_eq!(
                mem::alloc_pages_aligned(count as u64, order),
                expected.map(|page| addr(page as u64))
            );
            if let Some(page) = expected {
                free[page..page + count].fill(false);
                live.push((page, count));
            }
        }
        assert_eq!(
            mem::free_pages_total(),
            free.iter().filter(|&&bit| bit).count() as u64
        );
    }
}
