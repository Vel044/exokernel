//! UEFI 启动交接。EBS 前生成独立 DTB，在 /chosen 中登记系统表并预留内存图字段。
//! EBS 期间只原地更新固定长度字段，EL1 根据 DTB 读取内存图信息。
//! DTB 源树使用页对齐的 LoaderData，EL0 只读映射另行分配的副本。

mod fdt;
pub use fdt::EfiMemoryMap;

use uefi::boot::{allocate_pages, free_pages, AllocateType, MemoryType};

const _: () = assert!(fdt::MAX_FDT_SIZE as u64 == exo_abi::USER_DTB_MAX_SIZE);
const FDT_GUID: uefi::Guid = uefi::guid!("b1b621d5-f19c-41a5-830b-d9152c69aae0");

/// 检查来自固件或交接方的指针头部，返回有界总长度。
///
/// 安全前提：调用者确保地址至少指向可读的 8 字节；返回后继续使用完整切片时，
/// 调用者还须保证头部声明长度在当前地址空间可读且直到使用完毕不会被并发修改。
unsafe fn checked_size(addr: u64, limit: usize) -> Result<usize, &'static str> {
    if addr == 0 || addr > usize::MAX as u64 {
        return Err("invalid FDT address");
    }
    addr.checked_add(8).ok_or("FDT address overflow")?;
    let p = addr as *const u8;
    let mut header = [0u8; 8];
    for (i, b) in header.iter_mut().enumerate() {
        // 固件可能交付未对齐地址，避免宽读。
        *b = unsafe { core::ptr::read_volatile(p.add(i)) };
    }
    if u32::from_be_bytes(header[..4].try_into().unwrap()) != 0xd00d_feed {
        return Err("invalid FDT magic");
    }
    let n = u32::from_be_bytes(header[4..].try_into().unwrap()) as usize;
    if !(40..=limit).contains(&n) || addr.checked_add(n as u64).is_none() || n > isize::MAX as usize
    {
        return Err("invalid FDT length");
    }
    Ok(n)
}

/// EBS 前向 UEFI 申请独占 LoaderData，生成携带系统表地址的紧凑设备树。
/// 保留固件 FDT_GUID 优先、QEMU 内嵌 DTB 兜底的原有选择和日志。
pub fn allocate_new_fdt(systab: u64) -> Result<u64, &'static str> {
    let firmware_pa = uefi::system::with_config_table(|entries| {
        entries
            .iter()
            .rfind(|entry| entry.guid == FDT_GUID)
            .map_or(0, |entry| entry.address as u64)
    });
    uefi::println!(
        "[exo] DTB source: {}",
        if firmware_pa == 0 {
            "embedded QEMU"
        } else {
            "firmware"
        }
    );
    let bytes = if firmware_pa != 0 {
        // 安全前提：固件配置表 FDT_GUID 指向固件提供且在 EBS 前有效的完整 FDT。
        // 原始树可能带有大段尾部预留，2 MiB 上限只约束压紧后的最终树。
        let size = unsafe { checked_size(firmware_pa, u32::MAX as usize)? };
        uefi::println!("[exo] firmware DTB bytes={}", size);
        unsafe { core::slice::from_raw_parts(firmware_pa as *const u8, size) }
    } else {
        super::platform::FALLBACK_DTB.ok_or("firmware DTB required on this platform")?
    };
    let pages = fdt::MAX_FDT_SIZE.div_ceil(exo_abi::PAGE_SIZE as usize);
    let target = allocate_pages(
        AllocateType::MaxAddress(0xffff_ffff),
        MemoryType::LOADER_DATA,
        pages,
    )
    .map_err(|_| "no LoaderData for DTB")?;
    // 安全前提：新分配的独占连续页与固件树或静态内嵌树不重叠，页数由上式界定。
    let out = unsafe {
        core::slice::from_raw_parts_mut(target.as_ptr(), pages * exo_abi::PAGE_SIZE as usize)
    };
    // 清零全部页，避免映射尾页时暴露上次分配者的数据。
    for b in out.iter_mut() {
        unsafe { core::ptr::write_volatile(b, 0) }
    }
    match fdt::update_fdt(bytes, out, systab) {
        Ok(len) => {
            uefi::println!(
                "[exo] DTB handoff: {} bytes, device discovery runs in EL0",
                len
            );
            Ok(target.as_ptr() as u64)
        }
        Err(e) => {
            // 失败发生在 EBS 前，页仍由 UEFI 所有，释放本次完整分配。
            let _ = unsafe { free_pages(target, pages) };
            Err(e)
        }
    }
}

/// 仅限第一次 EBS 尝试前撤销交接，地址必须是 allocate_new_fdt 成功返回的独占分配。
pub unsafe fn free_fdt(addr: u64) {
    let pages = fdt::MAX_FDT_SIZE.div_ceil(exo_abi::PAGE_SIZE as usize);
    if let Some(target) = core::ptr::NonNull::new(addr as *mut u8) {
        let _ = unsafe { free_pages(target, pages) };
    }
}

/// 在固定 /chosen 属性上覆盖最终 UEFI 内存图信息，可在 EBS 重试时再次调用。
/// 不分配、不记录日志，也不调用固件服务。
///
/// # 安全
/// `fdt_addr` 指向独占、可写且与其他活动引用不重叠的完整 DTB，直到调用结束有效。
pub unsafe fn update_fdt_memmap(
    fdt_addr: u64,
    map_addr: u64,
    map_size: usize,
    desc_size: usize,
    desc_ver: u32,
) -> Result<(), &'static str> {
    let n = unsafe { checked_size(fdt_addr, fdt::MAX_FDT_SIZE)? };
    // 安全前提由调用方保证；头部长度已检查且符合用户态 DTB 窗口上限。
    let bytes = unsafe { core::slice::from_raw_parts_mut(fdt_addr as *mut u8, n) };
    fdt::update(bytes, map_addr, map_size, desc_size, desc_ver)
}

/// EL1 解析交接 DTB 中的系统表和四项内存图元数据，返回 DTB 总长度。
///
/// # 安全
/// `fdt_addr` 指向完整、可读且在调用期间不会并发修改的 DTB。
pub unsafe fn read_fdt(fdt_addr: u64) -> Result<(usize, EfiMemoryMap), &'static str> {
    let n = unsafe { checked_size(fdt_addr, fdt::MAX_FDT_SIZE)? };
    let bytes = unsafe { core::slice::from_raw_parts(fdt_addr as *const u8, n) };
    fdt::read(bytes)
}
