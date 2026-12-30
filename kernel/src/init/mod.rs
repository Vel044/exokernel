//! EL1 启动模块。向 EFI 启动代码提供 start_kernel，具体初始化步骤留在模块内部。

mod main;

pub(crate) use main::start_kernel;
