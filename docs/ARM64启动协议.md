# ARM64 外核启动协议

外核在两处交接启动信息。固件退出启动服务后，主核用 **DTB 物理地址和启动模式** 进入 EL1。EL1 建好用户地址空间后，用 **UserBootInfo v14 和完整 DTB 副本** 启动 libOS。内核内部的 `BootInfo` 已取消。

## 1. 对照 Linux 7.4 阅读主核路径

先看 [EFI 入口](../kernel/src/boot/efi.rs)，再看 [主核汇编](../kernel/src/boot/head.S)。以下是 QEMU TCG 开启虚拟化且从 EL2 交接时的顺序。缩进表示调用关系，箭头表示异常返回。

```text
UEFI 固件                         EL2
└── efi_pe_entry(handle, systab)     x0 = 镜像句柄，x1 = 系统表地址
    ├── LoadedImage                  用 PE 头核对装载范围，关闭协议
    └── efi_stub_common
        ├── check_platform_features  检查 4 KiB 页支持
        ├── setup_graphics           单独保存可用帧缓冲的物理范围
        └── efi_boot_kernel
            ├── allocate_new_fdt_and_exit_boot
            │   ├── allocate_new_fdt → update_fdt
            │   └── efi_exit_boot_services
            │       ├── GetMemoryMap
            │       ├── update_fdt_memmap
            │       └── ExitBootServices(handle, MapKey)
            └── efi_enter_kernel     x0 = DTB 物理地址，x1～x3 = 0
                └── primary_entry    仍在 EL2
                    ├── record_mmu_state      x19 记录入口 M 和 C 是否同时开启
                    ├── preserve_boot_args    x21 = x0，保存 x0～x3
                    ├── 切换启动栈，清零 x29
                    ├── __pi_create_init_idmap
                    ├── 维护缓存
                    └── bl init_kernel_el
                        └── eret ───────┐     x0 = 启动模式，x21 = DTB 物理地址
EL1                                     ↓
el1_entry    mov x20, x0             回到 bl 的下一条指令
├── __cpu_setup                      设置 TCR、MAIR 和浮点访问
└── __primary_switch
    ├── __enable_mmu                 写入临时根，首次开启 EL1 MMU
    └── start_kernel(x20, x21)       转成 Rust 的 x0、x1 两个参数
        ├── early_map_kernel         映射 DTB，读取 /chosen，再映射 EFI 内存图
        ├── init_el1_memory          初始化物理页池，建立并切换正式根
        ├── init_el1_platform        UART、GIC 和初始 VSpace
        ├── install_initial_libos    ELF、用户栈、启动页和 FDT 扩展块
        ├── 启动辅助核和调度器
        └── enter_el0 → eret
EL0
_start                               x0 = 0x40200000，指向 UserBootInfo
```

**两个容易混淆的返回点**

1. `ExitBootServices` 成功后仍在原异常级。这个调用的 `x1` 是内存图的 MapKey。随后 `efi_enter_kernel` 才把 DTB 地址放入 `x0`，将其余三个参数清零。
2. `bl init_kernel_el` 将下一条指令地址写入 `x30`。EL2 把它写入 `ELR_EL2`，把 `0x3c5` 写入 `SPSR_EL2`。首次 `eret` 进入 EL1h，屏蔽 DAIF，先执行 `mov x20, x0`。此处 `x0` 已经代表启动模式。

**对齐范围**　沿用 Linux 的 EFI 和主核公共步骤及寄存器分工。外核直接运行已加载的 PE 镜像，以链接符号 `__ImageBase` 和 PE 的 `SizeOfImage` 确定实际范围。没有命令行处理、KASLR 搬移、TPM 日志、异常重启清内存、initrd、EFI 运行时虚拟映射或 KVM 宿主切换。外核的 `start_kernel` 负责早期映射和后续初始化，持续运行在 EL1。

## 2. DTB 记录什么

[设备树构建](../kernel/src/boot/handoff/fdt.rs) 优先保留固件树的设备节点、保留区和原有启动属性。QEMU 缺树时回退到内置树，Pi 5 需要固件树。EFI 在低 4 GiB 中预留 2 MiB 的 LoaderData，压紧设备树，在 `/chosen` 新建或替换五个大端字段。最终长度包括新增字段和树头，超过 2 MiB 就停止交接。

| 属性 | 宽度 | 内容 |
| --- | --- | --- |
| `linux,uefi-system-table` | 64 位 | 固件系统表物理地址 |
| `linux,uefi-mmap-start` | 64 位 | 最终描述符数组物理地址，保留页内偏移 |
| `linux,uefi-mmap-size` | 32 位 | 数组有效字节数 |
| `linux,uefi-mmap-desc-size` | 32 位 | 遍历描述符时的步长 |
| `linux,uefi-mmap-desc-ver` | 32 位 | 描述符版本 |

数组保留在树外的 LoaderData 池。最终取图后只更新定长字段并调用 EBS，期间禁止分配、释放或向固件控制台输出。若首次 EBS 返回 `INVALID_PARAMETER`，[重试逻辑](../kernel/src/boot/efi/exit.rs) 用原缓冲区重新取图、重新回填、再尝试一次。成功后核对树中的五项与实际交接值。首次尝试后发生不可恢复错误时，只用直接串口报告并停止。

## 3. 入口级别与页表

| 固件入口 | 启动模式低 32 位 | PSCI | 调度定时器 |
| --- | --- | --- | --- |
| EL2，包括本次 QEMU TCG | `0xe12` | SMC | 物理定时器，PPI 30 |
| EL1，包括本次 QEMU HVF | `0xe11` | HVC | 虚拟定时器，PPI 27 |

EL2 安装两级异常向量，设置 16 字节对齐的 `SP_EL1`。设置 `HCR_EL2.RW` 并清除 TGE 和物理中断重定向位，配置 `CNTHCTL_EL2` 放行 EL1 物理计数器及定时器。若写入后 E2H 仍为 1，用 EL12 别名配置 EL1，启动模式第 32 位置 1。这个标志记录实际硬件状态，外核仍在 EL1 运行。直接 EL1 入口保留固件栈完成建表，通过同级 `eret` 进入公共汇编，全程跳过 EL2 寄存器。

1. [临时恒等表](../kernel/src/boot/head.rs) 位于镜像内。4 KiB 粒度，低 39 位 VA，L1 根按需引出 L2 的 2 MiB 块。首次 `eret` 前已覆盖镜像、启动栈、异常向量、页表自身和串口，明确设置 `SCTLR_EL1.M = 0`。进入 EL1 后才开启翻译。
2. [EL1 内存初始化](../kernel/src/memory/identity.rs) 先确保 EFI 数组可读，再按描述符步长整理范围。普通 RAM 包含 Loader、Boot Services 的代码和数据，以及 Conventional 页。只有可恒等访问的 Conventional 页进入分配器，排除用户地址窗口和帧缓冲。最大空闲段尾部的位图必须在写入前可访问。
3. [正式页表](../kernel/src/memory/mmu.rs) 允许普通 RAM 与设备使用不同属性。主核在无栈汇编片段中短暂关闭翻译，更换根、失效旧翻译再开启。辅助核直接使用正式根。临时表预算为 64 个分散的 1 GiB 窗口，可映射 RAM 和空闲页各允许 128 段合并后的区间，超出预算会停止并报告。

## 4. 交给 libOS 的布局

[共享 ABI](../abi/src/lib.rs) 参考 seL4 的附加区布局。外核继续使用自己的资源授权和系统调用。v14 与 v13 布局不兼容，内核和 libOS 要一起构建。

```text
0x4020_0000   UserBootInfo 主信息页，x0 指向这里
              magic、version、size、cpu_count、reserved、extraLen
0x4020_1000   UserBootInfoHeader，id = 6，len = 16 + totalsize
0x4020_1010   完整最终 DTB，保留 /chosen
0x4040_2000   514 页保留窗口的末端，不含该地址
0x4041_0000   UART 用户虚拟地址
```

[EL1](../kernel/src/init/main.rs) 只按实际使用页数分配，主信息页和扩展区分别清零，用户映射只读、不可执行，按 ASID 隔离。首版只有一个块，`extraLen = len`，不包括尾页填充。[EL0](../libos/src/main.rs) 核对版本、块类型、长度及 DTB 头后解析硬件。树内含 EFI 物理地址，但用户态没有因这次交接获得相应物理页的访问权。MMIO、DMA 和 Frame 映射不能覆盖保留窗口。任务退出后撤销映射、刷新 TLB，再回收主信息页和扩展副本。

## 5. 复现实验

在仓库根目录执行以下命令。第一项构建的 EFI 和 PDB 必须配对，寄存器验证应在其他场景重新构建之前运行。

```bash
LIBOS_APP=system-smoke ACT_KERNEL_PROVIDER=portable bash build.sh
python3 scripts/test_boot_registers.py
python3 scripts/test_dtb_handoff.py --hvf
bash scripts/qemu_boot_memory_lab.sh
```

- [寄存器断点](../scripts/test_boot_registers.py) 在隔离的 QEMU TCG 实例中分别检查内置和固件 DTB，默认在临时镜像定位入口后恢复原指令。使用本机相同 EDK2 固件时，还可用 `--entry-discovery blr` 直接在固件调用点断下。
- [系统回归](../scripts/test_dtb_handoff.py) 覆盖系统、独立进程、UART 和 USB。Apple Silicon 上加 `--hvf` 验证直接 EL1 入口。
- [内存实验](../scripts/qemu_boot_memory_lab.sh) 每次看到提示按一次 `n`，共六次。第 4 处应指向正式根，第 5、6 处只观察主信息页的一次分配。扩展区另行分配。
- Pi 5 需要单独串口或调试器验证首次 EL1 取指、临时根、正式根和用户态。构建和反汇编只能核对生成的指令。

## 6. 一次 QEMU 断点记录

下表取自 4 GiB RAM、四个 Cortex-A76、TCG、内置设备树的 `system-smoke` 镜像。物理地址随装载和编译结果变化，复测时应看寄存器之间的关系。

| 断点 | 本次观测 |
| --- | --- |
| `primary_entry` | EL2，`x0 = 0xffe00000`，`x1～x3 = 0` |
| `init_kernel_el_eret` | `x21 = 0xffe00000`，`x0 = 0xe12`，`SPSR_EL2 = 0x3c5`，`SCTLR_EL1.M = 0` |
| `el1_entry` | `PC = ELR_EL2 = 0x13c76b088`，单步后 `x20 = 0xe12` |
| `idmap_enabled` | `SCTLR_EL1.M = 1`，`TTBR0_EL1 = 0x13c704000` |
| EL1 读取内存图 | 数组从 `0x13cb40018` 开始，长度 `0x600`，步长 `0x30`，共 32 条描述符 |
| `el0_eret` | 四核正式根均为 `0x42000000` |
| libOS 的 `_start` | `x0 = 0x40200000`，`extraLen = 8322`，从 `0x40201010` 起的 8306 字节与入口 DTB 完全一致 |
| 任务退出 | 回收 1 页主信息和 3 页扩展副本 |

固件树路径另测到 8354 字节，扩展块含头共 8370 字节。两次都只比较同一次启动中 EL2 与 EL0 看到的 DTB。两棵树之间的 EFI 物理地址、设备节点和长度可以不同。

下面的宿主机测试覆盖内存图重试、DTB 大小边界、扩展头和设备发现。MapKey 失效分支由模拟固件触发。

```bash
mkdir -p target/boot-align
rustc --edition 2021 --test tests/efi_exit.rs -o target/boot-align/efi_exit && target/boot-align/efi_exit
rustc --edition 2021 --test tests/efi_fdt.rs -o target/boot-align/efi_fdt && target/boot-align/efi_fdt
rustc --edition 2021 --test abi/src/lib.rs -o target/boot-align/lib && target/boot-align/lib
cargo test --manifest-path tools/dtb-check/Cargo.toml
```
