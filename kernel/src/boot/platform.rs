//! EL2 启动阶段的平台差异。
//!
//! 这里只选择完整 DTB 的交接来源；EL1 的最小启动与授权
//! 清单位于 resource/resources.rs，设备发现统一由 EL0 完成。

#[cfg(all(feature = "qemu", feature = "pi5"))]
compile_error!("features `qemu` and `pi5` are mutually exclusive");

#[cfg(not(any(feature = "qemu", feature = "pi5")))]
compile_error!("enable exactly one platform feature: `qemu` or `pi5`");

/// QEMU EDK2 通常不在 UEFI ConfigTable 中提供 FDT，因此允许使用构建时
/// 嵌入的 QEMU virt DTB。Pi5 必须使用固件提供的真实 DTB。
#[cfg(feature = "qemu")]
pub static FALLBACK_DTB: Option<&[u8]> =
    Some(include_bytes!("../../../platform/qemu/qemu-virt.dtb"));

#[cfg(feature = "pi5")]
pub static FALLBACK_DTB: Option<&[u8]> = None;
