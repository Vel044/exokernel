//! EL1 和 libOS 共用的启动与系统调用 ABI。地址常量描述用户虚拟布局，物理资源由 EL1 授权。
#![no_std]

pub const PAGE_SIZE: u64 = 4096;

pub const USER_BASE: u64 = 0x4000_0000;
pub const USER_BOOT_INFO_VA: u64 = 0x4020_0000;
/// 扩展区紧跟整页 UserBootInfo，按 seL4 的顺序先放块头，再放 DTB。
pub const USER_BOOT_INFO_EXTRA_VA: u64 = USER_BOOT_INFO_VA + PAGE_SIZE;
/// 最终 DTB 上限只计算设备树本身，不含扩展头和页尾填充。
pub const USER_DTB_MAX_SIZE: u64 = 2 * 1024 * 1024;
pub const USER_BOOT_INFO_HEADER_SIZE: u64 = core::mem::size_of::<UserBootInfoHeader>() as u64;
/// 初始 VSpace 保留整段地址，末端不含。仅实际交接页有只读、不可执行的 PTE。
pub const USER_BOOT_INFO_END: u64 = USER_BOOT_INFO_EXTRA_VA
    + (USER_BOOT_INFO_HEADER_SIZE + USER_DTB_MAX_SIZE).div_ceil(PAGE_SIZE) * PAGE_SIZE;
pub const UART_VA: u64 = 0x4041_0000;
pub const PCI_ECAM_VA: u64 = 0x4050_0000;
pub const XHCI_VA: u64 = 0x4060_0000;
/// QEMU DTB中全部virtio-mmio transport页映射到这个EL0窗口。
pub const VIRTIO_MMIO_VA: u64 = 0x4070_0000;
pub const USER_HEAP_BASE: u64 = 0x4080_0000;
pub const USER_HEAP_SIZE: u64 = 4 * 1024 * 1024;
pub const USER_STACK_TOP: u64 = 0x4100_0000;
pub const USER_STACK_PAGES: u64 = 16;
pub const DMA_ARENA_BASE: u64 = 0x4120_0000;
pub const DMA_ARENA_END: u64 = 0x41e0_0000;
pub const USER_WINDOW_END: u64 = 0x4200_0000;
pub const FRAME_ARENA_BASE: u64 = 0x2_0000_0000;
// ACT权重约197MiB，运行时工作区约68MiB；512MiB arena允许用户态FS
// 先把文件读入普通Frame，再在余下窗口建立推理激活内存。
pub const FRAME_ARENA_END: u64 = 0x2_2000_0000;
/// ACT 的相机、状态和动作文件从 Frame arena 最后 32MiB 开始映射；前部留给
/// 模型、共享推理 workspace 和 ACL 持久权重，不增加任何 EL1 专用 ABI。
pub const ACT_INPUT_ARENA_BASE: u64 = FRAME_ARENA_BASE + 480 * 1024 * 1024;
// 每个由THREAD_CREATE分配的用户线程栈为256KiB。USB/UVC和JPEG解析会
// 经过较深的异步Future与解码调用链，64KiB不足以覆盖栈探针和临时状态。
pub const THREAD_STACK_PAGES: u64 = 64;
pub const THREAD_STACK_ARENA_BASE: u64 = FRAME_ARENA_END;
pub const THREAD_STACK_ARENA_END: u64 =
    THREAD_STACK_ARENA_BASE + 16 * THREAD_STACK_PAGES * PAGE_SIZE;
pub const THREAD_IPC_BUFFER_BASE: u64 = THREAD_STACK_ARENA_END;
pub const THREAD_IPC_BUFFER_END: u64 = THREAD_IPC_BUFFER_BASE + 16 * PAGE_SIZE;
/// 每个 VSpace 中预留给 libOS 自建堆的虚拟地址区间，末端不含。
pub const LIBOS_HEAP_BASE: u64 = THREAD_IPC_BUFFER_END;
pub const LIBOS_HEAP_END: u64 = LIBOS_HEAP_BASE + 32 * 1024 * 1024;
pub const IPC_MESSAGE_WORDS: usize = 4;

pub const SYS_PUTS: u64 = 2;
pub const SYS_EXIT: u64 = 5;
pub const SYS_MAP_MMIO: u64 = 6;
pub const SYS_IRQ_BIND: u64 = 7;
// 编号8曾用于已删除的直接中断等待接口。为保持ABI编号稳定而保留空洞。
pub const SYS_IRQ_ACK: u64 = 9;
pub const SYS_IRQ_UNBIND: u64 = 10;
pub const SYS_UNMAP_MMIO: u64 = 11;
pub const SYS_DMA_ALLOC: u64 = 12;
pub const SYS_DMA_FREE: u64 = 13;
pub const SYS_FRAME_ALLOC: u64 = 14;
pub const SYS_FRAME_FREE: u64 = 15;
pub const SYS_FRAME_MAP: u64 = 16;
pub const SYS_FRAME_UNMAP: u64 = 17;
pub const SYS_THREAD_CREATE: u64 = 18;
pub const SYS_THREAD_EXIT: u64 = 19;
pub const SYS_THREAD_YIELD: u64 = 20;
pub const SYS_THREAD_SET_PRIORITY: u64 = 21;
pub const SYS_ENDPOINT_CREATE: u64 = 22;
pub const SYS_ENDPOINT_SEND: u64 = 23;
pub const SYS_ENDPOINT_RECV: u64 = 24;
pub const SYS_ENDPOINT_CALL: u64 = 25;
pub const SYS_ENDPOINT_REPLY: u64 = 26;
pub const SYS_ENDPOINT_REPLY_RECV: u64 = 27;
pub const SYS_NOTIFICATION_CREATE: u64 = 28;
pub const SYS_NOTIFICATION_SIGNAL: u64 = 29;
pub const SYS_NOTIFICATION_WAIT: u64 = 30;
pub const SYS_NOTIFICATION_POLL: u64 = 31;
pub const SYS_NOTIFICATION_DESTROY: u64 = 32;
pub const SYS_THREAD_RUNTIME: u64 = 33;
pub const SYS_ENDPOINT_DESTROY: u64 = 34;
// 独立 VSpace/用户态 ProcessBuilder 接口从 35 开始，保留旧 ABI 编号。
pub const SYS_VSPACE_CREATE: u64 = 35;
pub const SYS_VSPACE_DESTROY: u64 = 36;
pub const SYS_FRAME_MAP_TO: u64 = 37;
pub const SYS_THREAD_CREATE_IN: u64 = 38;
pub const SYS_THREAD_START: u64 = 39;
pub const SYS_THREAD_SUSPEND: u64 = 40;
pub const SYS_THREAD_DESTROY: u64 = 41;

/// v1固定支持QEMU virt和Pi5的四个AArch64 CPU。
pub const MAX_CPUS: usize = 4;
/// 静态优先级范围为0..=63，数值越大越先运行。
pub const MAX_THREAD_PRIORITY: u8 = 63;
/// 相同优先级线程的强制轮转时间片。
pub const THREAD_TIME_SLICE_NS: u64 = 1_000_000;
/// IRQ绑定到发起系统调用的当前CPU。
pub const IRQ_TARGET_CURRENT: u64 = u64::MAX;

pub const USER_BOOT_INFO_MAGIC: u32 = 0x4558_4f42;
pub const USER_BOOT_INFO_VERSION: u16 = 14;
/// 与 seL4 的 SEL4_BOOTINFO_HEADER_FDT 编号一致。
pub const USER_BOOT_INFO_HEADER_FDT: u64 = 6;

pub const FRAME_RIGHT_READ: u64 = 1 << 0;
pub const FRAME_RIGHT_WRITE: u64 = 1 << 1;
pub const FRAME_RIGHT_EXECUTE: u64 = 1 << 2;

pub const SYS_ERR_INVALID: u64 = u64::MAX;
pub const SYS_ERR_NO_MEMORY: u64 = u64::MAX - 1;
pub const SYS_ERR_NO_SLOT: u64 = u64::MAX - 2;
pub const SYS_ERR_DENIED: u64 = u64::MAX - 3;
pub const SYS_ERR_BUSY: u64 = u64::MAX - 4;
pub const SYS_ERR_CONFLICT: u64 = u64::MAX - 5;
pub const SYS_ERR_NOT_FOUND: u64 = u64::MAX - 6;
pub const SYS_ERR_WOULD_BLOCK: u64 = u64::MAX - 7;

pub const fn is_sys_error(value: u64) -> bool {
    value >= SYS_ERR_WOULD_BLOCK
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(transparent)]
pub struct FrameHandle(pub u64);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(transparent)]
pub struct MappingHandle(pub u64);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(transparent)]
pub struct ThreadHandle(pub u64);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(transparent)]
pub struct EndpointHandle(pub u64);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(transparent)]
pub struct NotificationHandle(pub u64);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(transparent)]
pub struct ReplyHandle(pub u64);

/// 独立用户地址空间句柄。
///
/// Kernel内部同时把它作为第一阶段的资源隔离域标识；句柄本身不暴露
/// 页表根物理地址或ASID，避免EL0把地址空间实现细节当成硬件资源使用。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(transparent)]
pub struct VSpaceHandle(pub u64);

/// 创建目标 VSpace 内线程时由 EL0 提交的固定布局参数。
///
/// Kernel只在SVC期间复制这段结构，不保存其中的EL0指针；entry和stack
/// 必须分别落在目标VSpace的RX和RW映射中。
#[derive(Clone, Copy, Debug, Default)]
#[repr(C)]
pub struct ThreadCreateConfig {
    pub entry: u64,
    pub stack_pointer: u64,
    pub arg0: u64,
    pub arg1: u64,
    pub cpu: u8,
    pub priority: u8,
    pub max_control_priority: u8,
    pub reserved: u8,
}

/// 线程固定 IPC buffer 中的消息格式。
///
/// Kernel 只复制这 48 字节，不保存任意 EL0 指针；大数据通过 Frame
/// 映射后的共享内存传递，IPC 消息只携带控制信息和共享区描述。
#[derive(Clone, Copy, Default)]
#[repr(C)]
pub struct IpcMessage {
    pub label: u64,
    pub words: [u64; IPC_MESSAGE_WORDS],
    pub reply: ReplyHandle,
}

impl Default for ReplyHandle {
    fn default() -> Self {
        Self(0)
    }
}

/// EL1 交给初始 libOS 的只读主信息页。x0 指向此结构，设备目录由 EL0 解析。
#[derive(Clone, Copy, Default)]
#[repr(C)]
#[allow(non_snake_case)] // extraLen 沿用 seL4_BootInfo 的字段名。
pub struct UserBootInfo {
    /// 启动结构标记、ABI 版本及结构长度。
    pub magic: u32,
    pub version: u16,
    pub size: u16,
    /// 初始任务运行时已上线并参与调度的 CPU 数量。
    pub cpu_count: u32,
    /// 显式补齐到 8 字节，避免复制结构时带入未初始化的填充字节。
    pub reserved: u32,
    /// 所有扩展块的有效字节总数，包含块头，不含主信息页和末页填充。
    pub extraLen: u64,
}

/// ARM64 启动扩展头为两个本机字。v14 只有一个完整的 FDT 块。
#[derive(Clone, Copy)]
#[repr(C)]
pub struct UserBootInfoHeader {
    /// 扩展数据类型。
    pub id: u64,
    /// 从块头首字节到块内容末端的总长度。
    pub len: u64,
}

const _: () = assert!(core::mem::size_of::<UserBootInfo>() == 24);
const _: () = assert!(USER_BOOT_INFO_HEADER_SIZE == 16);
const _: () = assert!(USER_BOOT_INFO_END <= UART_VA);

impl UserBootInfo {
    pub fn new(cpu_count: u32, extra_len: u64) -> Self {
        Self {
            magic: USER_BOOT_INFO_MAGIC,
            version: USER_BOOT_INFO_VERSION,
            size: core::mem::size_of::<Self>() as u16,
            cpu_count,
            reserved: 0,
            extraLen: extra_len,
        }
    }

    /// libOS 先验证固定主信息，再访问下一页。旧版布局不能按 v14 解读。
    pub fn is_valid(&self) -> bool {
        self.magic == USER_BOOT_INFO_MAGIC
            && self.version == USER_BOOT_INFO_VERSION
            && self.size as usize == core::mem::size_of::<Self>()
            && self.reserved == 0
            && (1..=MAX_CPUS as u32).contains(&self.cpu_count)
    }
}

impl UserBootInfoHeader {
    /// DTB 固定头占 40 字节，长度上限与 EFI 交接时的检查一致。
    pub fn for_fdt(size: usize) -> Option<Self> {
        if !(40..=USER_DTB_MAX_SIZE as usize).contains(&size) {
            return None;
        }
        Some(Self {
            id: USER_BOOT_INFO_HEADER_FDT,
            len: USER_BOOT_INFO_HEADER_SIZE + size as u64,
        })
    }

    /// 先核对块类型和两份长度，再按大端读取 DTB 的 magic 与 totalsize。
    /// 只需读取扩展区第一页内的 8 个字节，即可确定后续可读切片的长度。
    pub fn fdt_size(&self, extra_len: u64, prefix: &[u8]) -> Option<usize> {
        if self.id != USER_BOOT_INFO_HEADER_FDT || self.len != extra_len {
            return None;
        }
        let magic = u32::from_be_bytes(prefix.get(..4)?.try_into().ok()?);
        let size = u32::from_be_bytes(prefix.get(4..8)?.try_into().ok()?) as usize;
        if magic != 0xd00d_feed || Self::for_fdt(size)?.len != self.len {
            return None;
        }
        Some(size)
    }
}

#[cfg(test)]
mod boot_tests {
    use super::*;

    fn prefix(size: u32) -> [u8; 8] {
        let mut bytes = [0xd0, 0x0d, 0xfe, 0xed, 0, 0, 0, 0];
        bytes[4..].copy_from_slice(&size.to_be_bytes());
        bytes
    }

    #[test]
    fn user_boot_info_layout() {
        let mut info = UserBootInfo::new(4, 16 + 8100);
        assert!(info.is_valid());
        assert_eq!(info.version, 14);
        assert_eq!(info.size, 24);
        assert_eq!(core::mem::offset_of!(UserBootInfo, extraLen), 16);
        assert_eq!(USER_BOOT_INFO_EXTRA_VA, 0x4020_1000);
        assert_eq!(USER_BOOT_INFO_END, 0x4040_2000);
        assert_eq!(UART_VA, 0x4041_0000);
        info.version = 13;
        assert!(!info.is_valid());
        info.version = 14;
        info.size -= 1;
        assert!(!info.is_valid());
    }

    #[test]
    fn fdt_page_boundaries() {
        for (size, pages) in [(40, 1), (4080, 1), (4081, 2), (8100, 2), (2 << 20, 513)] {
            let header = UserBootInfoHeader::for_fdt(size).unwrap();
            assert_eq!(header.id, 6);
            assert_eq!(header.len, size as u64 + 16);
            assert_eq!(header.len.div_ceil(PAGE_SIZE), pages);
            assert_eq!(
                header.fdt_size(header.len, &prefix(size as u32)),
                Some(size)
            );
        }
        assert!(UserBootInfoHeader::for_fdt(39).is_none());
        assert!(UserBootInfoHeader::for_fdt((2 << 20) + 1).is_none());
        assert!(UserBootInfoHeader::for_fdt(usize::MAX).is_none());
    }

    #[test]
    fn reject_inconsistent_or_truncated_fdt() {
        let header = UserBootInfoHeader::for_fdt(8100).unwrap();
        let mut bytes = prefix(8100);
        let other = UserBootInfoHeader { id: 0, ..header };
        assert!(other.fdt_size(header.len, &bytes).is_none());
        assert!(header.fdt_size(header.len + 1, &bytes).is_none());
        assert!(header.fdt_size(header.len, &bytes[..7]).is_none());
        assert!(header.fdt_size(header.len, &prefix(8101)).is_none());
        for len in [0, 15, 16, 55, u64::MAX] {
            let bad = UserBootInfoHeader { len, ..header };
            assert!(bad.fdt_size(len, &bytes).is_none());
        }
        bytes[0] = 0;
        assert!(header.fdt_size(header.len, &bytes).is_none());
    }
}
