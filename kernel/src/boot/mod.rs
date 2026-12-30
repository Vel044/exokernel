//! EFI 生成交接设备树，主核汇编进入 EL1，ELF 加载器准备用户镜像。

pub(crate) mod efi;
pub(crate) mod elf;
pub(crate) mod handoff;
pub(crate) mod head;
pub(crate) mod platform;
