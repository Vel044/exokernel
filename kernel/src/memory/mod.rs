//! 物理内存对象和 EL0 虚拟地址映射。

pub(crate) mod frame;
pub(crate) mod identity;
pub(crate) mod mmu;
pub(crate) mod physical;
#[cfg(feature = "boot-memory-lab")]
pub(crate) mod boot_lab;
pub(crate) mod vspace;
