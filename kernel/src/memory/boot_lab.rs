//! QEMU 启动实验。CPU0 在启动其他核之前暂停，允许在 monitor 中独立读物理内存。
//! 观测代码只取样，实际分配和建表仍走 init/main.rs 中的常规启动路径。
use super::physical;
use crate::{resources::PLATFORM, uart};
use exo_abi::PAGE_SIZE;

const PA_MASK: u64 = 0x0000_ffff_ffff_f000;

fn field(label: &str, value: u64) {
    uart::puts(" ");
    uart::puts(label);
    uart::puts("=");
    uart::hex(value);
}

fn stage(name: &str) {
    uart::puts("\n[boot-lab] ");
    uart::puts(name);
}

fn pause() {
    uart::puts("\n[boot-lab] press n to continue\n");
    let base = PLATFORM.uart_pa;
    // QEMU PL011 的同值 VA 在切表前后都可访问。FR.RXFE 清零后从 DR 读一个字节。
    unsafe {
        loop {
            if ((base + 0x18) as *const u32).read_volatile() & (1 << 4) == 0
                && (base as *const u32).read_volatile() as u8 == b'n'
            {
                return;
            }
            core::hint::spin_loop();
        }
    }
}

// 仅用于页池保留的位图或当前存活的页表。地址由调用方从真实内核对象取得，按 8 字节对齐。
fn read_word(pa: u64) -> u64 {
    unsafe { (pa as *const u64).read_volatile() }
}

pub(crate) struct Sample {
    page: u64,
    word_pa: u64,
    mask: u64,
    before: u64,
    free: u64,
}

fn candidate() -> Sample {
    let (page, word_pa, mask) = physical::lab_free_page().expect("no free sample page");
    let before = read_word(word_pa);
    let free = physical::free_pages_total();
    field("candidate_pa", page);
    field("word_pa", word_pa);
    field("word", before);
    field("mask", mask);
    field("free_pages", free);
    assert_eq!(before & mask, 0);
    Sample {
        page,
        word_pa,
        mask,
        before,
        free,
    }
}

fn check_allocation(sample: Sample, pa: u64) {
    let after = read_word(sample.word_pa);
    let free = physical::free_pages_total();
    field("allocated_pa", pa);
    field("word_pa", sample.word_pa);
    field("word", after);
    field("xor", sample.before ^ after);
    field("free_pages", free);
    assert_eq!(pa, sample.page);
    assert_eq!(sample.before ^ after, sample.mask);
    assert_eq!(free, sample.free - 1);
}

pub(crate) fn bitmap_ready(free_count: usize, ram_count: usize, first_pa: u64) -> Sample {
    stage("1 bitmap ready");
    let (regions_pa, region_count) = physical::lab_regions();
    field("boot_free_ranges", free_count as u64);
    field("boot_ram_ranges", ram_count as u64);
    field("range0_pa", first_pa);
    field("regions_pa", regions_pa);
    field("region_count", region_count as u64);
    let sample = candidate();
    pause();
    sample
}

pub(crate) fn root_created(sample: Sample, root: u64) {
    stage("2 empty root");
    check_allocation(sample, root);
    let nonzero = (0..512).filter(|i| read_word(root + 8 * i) != 0).count();
    field("nonzero_entries", nonzero as u64);
    assert_eq!(nonzero, 0);
    pause();
}

// 按当前 4 KiB 粒度、低 39 位 VA 的页表格式解码，打印每一级可用 xp 读取的表项地址。
fn walk(root: u64, va: u64) -> (u64, u64) {
    let mut table = root;
    field("va", va);
    for (level, shift) in [("L1", 30), ("L2", 21), ("L3", 12)] {
        let entry_pa = table + 8 * ((va >> shift) & 511);
        let entry = read_word(entry_pa);
        field(level, entry_pa);
        field("desc", entry);
        if shift > 12 && entry & 3 == 3 {
            table = entry & PA_MASK;
            continue;
        }
        assert_eq!(entry & 3, if shift == 12 { 3 } else { 1 });
        let offset = (1u64 << shift) - 1;
        let pa = (entry & PA_MASK & !offset) | (va & offset);
        field("pa", pa);
        assert_eq!(pa, va);
        return (entry_pa, entry);
    }
    unreachable!()
}

pub(crate) fn root_filled(root: u64) {
    stage("3 populated root");
    walk(root, root);
    pause();
}

pub(crate) fn activated(root: u64) {
    stage("4 active root");
    let (ttbr, sctlr, par): (u64, u64, u64);
    // EL1 读真实寄存器。AT 用当前 EL1 读权限翻译根页地址，ISB 后从 PAR_EL1 获取结果。
    unsafe {
        core::arch::asm!(
            "mrs {ttbr}, ttbr0_el1", "mrs {sctlr}, sctlr_el1",
            "at s1e1r, {va}", "isb", "mrs {par}, par_el1",
            ttbr = out(reg) ttbr, sctlr = out(reg) sctlr, par = out(reg) par,
            va = in(reg) root, options(nostack),
        );
    }
    field("ttbr0", ttbr);
    field("sctlr", sctlr);
    field("par", par);
    assert_eq!(ttbr & PA_MASK, root);
    assert_eq!(sctlr & 1, 1);
    assert_eq!(par & 1, 0);
    assert_eq!(par & PA_MASK, root);
    pause();
}

pub(crate) fn before_user_boot_info(root: u64) -> (Sample, (u64, u64)) {
    stage("5 before UserBootInfo alloc_page");
    let sample = candidate();
    let leaf = walk(root, sample.page);
    pause();
    (sample, leaf)
}

pub(crate) fn after_user_boot_info((sample, leaf): (Sample, (u64, u64)), root: u64, pa: u64) {
    stage("6 after UserBootInfo alloc_page");
    check_allocation(sample, pa);
    assert_eq!(walk(root, pa), leaf);
    assert_eq!(pa % PAGE_SIZE, 0);
    uart::puts("\n[boot-lab] PASS\n");
    pause();
}
