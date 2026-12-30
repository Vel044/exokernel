//! UEFI 镜像入口与启动服务交接。
//!
//! 固件交付 EFI 镜像句柄和系统表。这里在 EBS 前收集镜像与显示资源，
//! 创建包含固件信息的 DTB，并把最终内存图留在 LoaderData 缓冲区中。
//! 最终内存图通过 DTB 的 /chosen 交给后续启动阶段。

use core::ffi::c_void;
use core::mem::{align_of, size_of};
use core::ptr;
use core::sync::atomic::{AtomicU64, Ordering};
use uefi::proto::console::gop::GraphicsOutput;
use uefi::proto::loaded_image::LoadedImage;
use uefi::{Handle, Status};
use uefi_raw::table::boot::{BootServices, MemoryDescriptor, MemoryType};
use uefi_raw::table::system::SystemTable;

mod exit;

// EBS 前由主核写入，EBS 后供 EL1 读取；存储值是地址和长度，不持有协议。
static IMAGE_BASE: AtomicU64 = AtomicU64::new(0);
static IMAGE_SIZE: AtomicU64 = AtomicU64::new(0);
static FRAMEBUFFER_BASE: AtomicU64 = AtomicU64::new(0);
static FRAMEBUFFER_SIZE: AtomicU64 = AtomicU64::new(0);

extern "C" {
    // PE/COFF 链接器定义此符号，装载后指向当前镜像的 DOS 头。
    static __ImageBase: u8;
}

/// 读取已验证的 EFI 镜像物理范围，供后续页表和物理页保护使用。
/// 在 EFI 入口完成镜像校验以前调用会返回 (0, 0)。
pub fn image_range() -> (u64, u64) {
    (
        IMAGE_BASE.load(Ordering::Acquire),
        IMAGE_SIZE.load(Ordering::Acquire),
    )
}

/// 返回 EBS 前从 GOP 复制的帧缓冲物理地址和字节数。
pub fn framebuffer() -> Option<(u64, u64)> {
    let base = FRAMEBUFFER_BASE.load(Ordering::Acquire);
    let size = FRAMEBUFFER_SIZE.load(Ordering::Acquire);
    (base != 0 && size != 0).then_some((base, size))
}

/// 从已装载的 PE32+ 头中读取 SizeOfImage。只访问镜像基址的前一页。
///
/// 安全前提：固件已经装载当前镜像且 `__ImageBase` 指向可读的 PE 头。
/// 对偏移、签名和长度进行检查，避免把无效头部当成可信的镜像范围。
unsafe fn pe_image_range() -> Option<(u64, u64)> {
    let base = ptr::addr_of!(__ImageBase) as usize;
    if base == 0 {
        return None;
    }
    let p = base as *const u8;
    // 逐字节读取避免依赖固件交付地址的访问对齐属性。
    let read16 = |offset: usize| -> u16 {
        let a = unsafe { ptr::read_volatile(p.add(offset)) };
        let b = unsafe { ptr::read_volatile(p.add(offset + 1)) };
        u16::from_le_bytes([a, b])
    };
    let read32 = |offset: usize| -> u32 {
        let bytes = [
            unsafe { ptr::read_volatile(p.add(offset)) },
            unsafe { ptr::read_volatile(p.add(offset + 1)) },
            unsafe { ptr::read_volatile(p.add(offset + 2)) },
            unsafe { ptr::read_volatile(p.add(offset + 3)) },
        ];
        u32::from_le_bytes(bytes)
    };
    if read16(0) != 0x5a4d {
        return None;
    }
    let pe = read32(0x3c) as usize;
    // PE 签名、COFF 头和 SizeOfImage 必须都位于首个 4 KiB 页面。
    if !(0x40..=4096 - 24 - 60).contains(&pe)
        || read32(pe) != 0x0000_4550
        || read16(pe + 4) != 0xaa64
        || read16(pe + 24) != 0x20b
        || read16(pe + 20) < 60
    {
        return None;
    }
    let size = read32(pe + 24 + 56) as u64;
    if size < (pe + 24 + 60) as u64 || (base as u64).checked_add(size).is_none() {
        return None;
    }
    Some((base as u64, size))
}

/// 固件通过 PE 入口传入 x0=镜像句柄、x1=UEFI 系统表。
#[unsafe(export_name = "efi_main")]
pub unsafe extern "efiapi" fn efi_pe_entry(handle: Handle, systab: *const c_void) -> Status {
    if systab.is_null() {
        return Status::INVALID_PARAMETER;
    }
    // 1. 校验系统表，再把固件传入的句柄和系统表指针交给 UEFI 库。
    let table = systab.cast::<SystemTable>();
    // 安全前提：UEFI 的 EFI 入口协议保证系统表指针可读；先核对表头签名。
    if unsafe { (*table).header.signature } != SystemTable::SIGNATURE
        || unsafe { (*table).boot_services }.is_null()
    {
        return Status::INVALID_PARAMETER;
    }
    unsafe {
        uefi::boot::set_image_handle(handle);
        uefi::table::set_system_table(table);
    }
    if let Err(error) = uefi::helpers::init() {
        return error.status();
    }
    uefi::println!("[exo] UEFI console: boot, pre-EBS");

    // 2. 对照固件记录和镜像自身的 PE 头，取得实际装载范围。
    let image = match uefi::boot::open_protocol_exclusive::<LoadedImage>(handle) {
        Ok(image) => image,
        Err(error) => return error.status(),
    };
    let (reported_base, reported_size) = image.info();
    let (base, size) = match unsafe { pe_image_range() } {
        Some(range) => range,
        None => {
            uefi::println!("[exo] invalid PE image header");
            return Status::LOAD_ERROR;
        }
    };
    // 固件记录可用于交叉检查；运行中 __ImageBase 所指的 PE 头作为镜像范围来源。
    if base != reported_base as u64 || size != reported_size as u64 {
        uefi::println!("[exo] warning: firmware LoadedImage range differs from PE header");
    }
    uefi::println!(
        "[exo] PE base={:#x} size={:#x} LoadedImage base={:#x} size={:#x}",
        base,
        size,
        reported_base as u64,
        reported_size
    );
    IMAGE_SIZE.store(size, Ordering::Relaxed);
    IMAGE_BASE.store(base, Ordering::Release);
    drop(image); // EBS 前关闭 LoadedImage 的独占协议访问。

    // 3. 准备退出启动服务后使用的直接串口，进入公共启动流程。
    crate::uart::init(crate::resources::PLATFORM.uart_pa);
    efi_stub_common(handle, table)
}

/// 外核按原址运行，不解析命令行、不搬移镜像，也不加载 initrd。
/// ARM64 只使用 4 KiB 页，在读取显示信息前先确认处理器支持该粒度。
fn efi_stub_common(handle: Handle, table: *const SystemTable) -> Status {
    // 1. 检查 CPU 页粒度。
    if !check_platform_features() {
        return Status::UNSUPPORTED;
    }
    // 2. 若有可用帧缓冲，单独保存物理范围。
    setup_graphics();
    // 3. 准备设备树，退出启动服务，进入主核汇编。
    efi_boot_kernel(handle, table)
}

fn check_platform_features() -> bool {
    // TGran4 为 0xf 表示不支持 4 KiB 粒度，镜像没有其他页大小的启动路径。
    (mrs!("id_aa64mmfr0_el1") >> 28) & 0xf != 0xf
}

fn setup_graphics() {
    // GOP 只在 EBS 前可用。复制地址和长度后关闭协议，不保留固件对象。
    if let Ok(handle) = uefi::boot::get_handle_for_protocol::<GraphicsOutput>() {
        if let Ok(mut gop) = uefi::boot::open_protocol_exclusive::<GraphicsOutput>(handle) {
            if gop.current_mode_info().pixel_format()
                == uefi::proto::console::gop::PixelFormat::BltOnly
            {
                return;
            }
            let mut fb = gop.frame_buffer();
            let fb_base = fb.as_mut_ptr() as u64;
            let fb_size = fb.size() as u64;
            FRAMEBUFFER_SIZE.store(fb_size, Ordering::Relaxed);
            FRAMEBUFFER_BASE.store(fb_base, Ordering::Release);
        }
    }
}

fn efi_boot_kernel(handle: Handle, table: *const SystemTable) -> Status {
    match allocate_new_fdt_and_exit_boot(handle, table) {
        Ok(fdt_addr) => efi_enter_kernel(fdt_addr),
        Err(status) => status,
    }
}

/// 先完成所有会申请内存的设备树操作，再获取最终内存图并退出启动服务。
fn allocate_new_fdt_and_exit_boot(
    handle: Handle,
    table: *const SystemTable,
) -> Result<u64, Status> {
    let fdt_addr = match super::handoff::allocate_new_fdt(table as u64) {
        Ok(fdt_addr) => fdt_addr,
        Err(error) => {
            uefi::println!("[exo] DTB handoff failed: {}", error);
            return Err(Status::LOAD_ERROR);
        }
    };
    uefi::println!("[exo] calling ExitBootServices...");
    // 安全前提：系统表和启动服务指针来自经过签名校验的固件；所有协议均已关闭。
    // 只有尚未尝试 EBS 的失败才会返回 Err，此时可以释放设备树。
    if let Err(status) = unsafe { efi_exit_boot_services(handle, table, fdt_addr) } {
        unsafe { super::handoff::free_fdt(fdt_addr) };
        return Err(status);
    }
    Ok(fdt_addr)
}

/// 已尝试 EBS 后部分固件服务可能已关闭。失败时只使用直接 UART 并停止。
fn halt_after_exit_failure() -> ! {
    crate::uart::puts("[exo] ExitBootServices failed\r\n");
    loop {
        core::hint::spin_loop();
    }
}

/// 获取最终内存图、原地回填 DTB，再用该次 MapKey 退出启动服务。
///
/// 第一次退出因 MapKey 失效而返回 INVALID_PARAMETER 时，在同一缓冲区
/// 重取内存图并重新回填 DTB，然后只再尝试一次 EBS。两次最终取图到 EBS
/// 之间没有分配、释放、固件控制台输出或其他启动服务调用。
unsafe fn efi_exit_boot_services(
    handle: Handle,
    table: *const SystemTable,
    fdt_addr: u64,
) -> Result<(), Status> {
    let bs: *mut BootServices = unsafe { (*table).boot_services };
    if bs.is_null() {
        return Err(Status::INVALID_PARAMETER);
    }
    // 初始探测和分配均发生在第一次尝试 EBS 之前。
    let mut requested = 0usize;
    let mut key = 0usize;
    let mut desc_size = 0usize;
    let mut desc_version = 0u32;
    let status = unsafe {
        ((*bs).get_memory_map)(
            &mut requested,
            ptr::null_mut(),
            &mut key,
            &mut desc_size,
            &mut desc_version,
        )
    };
    if status != Status::BUFFER_TOO_SMALL {
        return Err(if status == Status::SUCCESS {
            Status::LOAD_ERROR
        } else {
            status
        });
    }
    if desc_size < size_of::<MemoryDescriptor>() || requested == 0 {
        return Err(Status::LOAD_ERROR);
    }
    let mut capacity = requested
        .checked_add(desc_size.checked_mul(32).ok_or(Status::OUT_OF_RESOURCES)?)
        .ok_or(Status::OUT_OF_RESOURCES)?;

    // 状态机回调只调用 GetMemoryMap / ExitBootServices 和本地 DTB 更新。
    // 原始服务表、镜像句柄、缓冲区均由固件保证在此阶段有效。
    struct FinalExit {
        bs: *mut BootServices,
        handle: Handle,
        fdt_addr: u64,
        buffer: *mut u8,
        capacity: usize,
    }
    impl exit::Operations for FinalExit {
        type Error = Status;

        fn get_memory_map(&mut self) -> exit::MapResult<Status> {
            let mut map_size = self.capacity;
            let mut key = 0usize;
            let mut stride = 0usize;
            let mut version = 0u32;
            let status = unsafe {
                ((*self.bs).get_memory_map)(
                    &mut map_size,
                    self.buffer.cast::<MemoryDescriptor>(),
                    &mut key,
                    &mut stride,
                    &mut version,
                )
            };
            if status == Status::BUFFER_TOO_SMALL {
                return exit::MapResult::TooSmall {
                    required: map_size,
                    desc_size: stride,
                    error: status,
                };
            }
            if status != Status::SUCCESS {
                return exit::MapResult::Error(status);
            }
            if map_size == 0
                || map_size > self.capacity
                || stride < size_of::<MemoryDescriptor>()
                || map_size % stride != 0
            {
                return exit::MapResult::Error(Status::LOAD_ERROR);
            }
            exit::MapResult::Success(exit::MemoryMap {
                key,
                size: map_size,
                desc_size: stride,
                desc_version: version,
            })
        }

        fn fill_dtb(&mut self, map: exit::MemoryMap) -> Result<(), Status> {
            // 两块 LoaderData 都是独占有效的，回填只覆盖已有固定长度属性。
            unsafe {
                super::handoff::update_fdt_memmap(
                    self.fdt_addr,
                    self.buffer as u64,
                    map.size,
                    map.desc_size,
                    map.desc_version,
                )
            }
            .map_err(|_| Status::LOAD_ERROR)
        }

        fn exit_boot_services(&mut self, key: usize) -> exit::ExitResult<Status> {
            let status = unsafe { ((*self.bs).exit_boot_services)(self.handle.as_ptr(), key) };
            if status == Status::SUCCESS {
                exit::ExitResult::Success
            } else if status == Status::INVALID_PARAMETER {
                exit::ExitResult::InvalidParameter(status)
            } else {
                exit::ExitResult::Error(status)
            }
        }
    }

    for _ in 0..4 {
        let mut buffer: *mut u8 = ptr::null_mut();
        let status =
            unsafe { ((*bs).allocate_pool)(MemoryType::LOADER_DATA, capacity, &mut buffer) };
        if status != Status::SUCCESS {
            return Err(status);
        }
        if buffer.is_null() || (buffer as usize) % align_of::<MemoryDescriptor>() != 0 {
            if !buffer.is_null() {
                let _ = unsafe { ((*bs).free_pool)(buffer) };
            }
            return Err(Status::LOAD_ERROR);
        }
        let mut ops = FinalExit {
            bs,
            handle,
            fdt_addr,
            buffer,
            capacity,
        };
        match exit::run(&mut ops) {
            Ok(map) => {
                // 已退出服务。用成功所对应的那次取图结果核对 /chosen，不再调用固件。
                let expected = super::handoff::EfiMemoryMap {
                    system_table: table as u64,
                    map_addr: buffer as u64,
                    map_size: map.size,
                    desc_size: map.desc_size,
                    desc_ver: map.desc_version,
                };
                // DTB 和最终内存图由独占的 LoaderData 保留，当前仍使用固件恒等映射。
                let (_, actual) =
                    unsafe { super::handoff::read_fdt(fdt_addr) }.expect("bad EFI FDT");
                assert_eq!(actual, expected, "EFI FDT mismatch after ExitBootServices");
                return Ok(());
            }
            Err(exit::Failure::AfterExit(_)) => halt_after_exit_failure(),
            Err(exit::Failure::BeforeExit(error)) => {
                let _ = unsafe { ((*bs).free_pool)(buffer) };
                return Err(error);
            }
            Err(exit::Failure::Resize {
                required,
                desc_size: stride,
            }) => {
                // 确认尚未尝试 EBS，才允许释放旧缓冲区并重新分配。
                let _ = unsafe { ((*bs).free_pool)(buffer) };
                if stride < size_of::<MemoryDescriptor>() || required == 0 {
                    return Err(Status::LOAD_ERROR);
                }
                capacity = required
                    .checked_add(stride.checked_mul(32).ok_or(Status::OUT_OF_RESOURCES)?)
                    .ok_or(Status::OUT_OF_RESOURCES)?;
            }
        }
    }
    Err(Status::OUT_OF_RESOURCES)
}

/// 用 AArch64 Linux 启动约定将 DTB 地址交给内核汇编入口。
fn efi_enter_kernel(fdt_addr: u64) -> ! {
    crate::uart::puts("[exo] post-EBS direct UART OK\r\n");
    // 安全前提：DTB 和内存图已放入受保留的 LoaderData，启动入口不会返回。
    unsafe { super::head::primary_entry(fdt_addr, 0, 0, 0) }
}
