# Exokernel：面向机器人驱动与运行时的外核原型

本项目探索面向异构机器人的操作系统：EL1 内核负责资源授权、地址空间、线程和中断投递；EL0 libOS 负责设备协议、文件系统、运行时和应用策略。当前实现为 AArch64 原型，开发入口为 QEMU virt，另有 Raspberry Pi 5 启动与设备适配路径。

**第一次参与驱动迁移工作，请先读 [驱动协作入口](docs/驱动移植/README.md)。** Linux → IR 自动化目前是待开展的协作方向；仓库中的 Rust 驱动适配代码是目标侧参考，不是自动翻译 Linux 驱动的产物。

## 快速开始：用 QEMU 启动 Exokernel

第一次运行建议选 `system-smoke`。脚本会编译内核和 libOS，创建临时启动盘，在 QEMU 中启动 AArch64 系统并检查串口输出。全程无需连接机器人、准备模型或手动创建 `esp.img`。

### 1. 安装依赖

**Windows 10 / 11（WSL 2 + Ubuntu 24.04）**

构建脚本使用 Bash，测试脚本会在 `/tmp` 创建启动盘。Windows 用户可在 WSL 2 中运行整套流程。已有 Ubuntu 24.04 的 WSL 2 环境可直接打开 Ubuntu 终端，跳到下方的依赖安装步骤。

首次安装时，以管理员身份打开 **PowerShell**，按 [微软 WSL 安装指南](https://learn.microsoft.com/zh-cn/windows/wsl/install) 执行以下命令，并按提示重启。

```powershell
wsl --install -d Ubuntu-24.04
```

重启后在 **PowerShell** 中检查 Ubuntu 的 `VERSION` 列为 `2`，再进入 Ubuntu。首次启动时按提示创建 Linux 用户名和密码。

```powershell
wsl -l -v
wsl -d Ubuntu-24.04
```

从这里开始，Windows 用户的所有命令都在 **Ubuntu 终端**中执行。建议在 [WSL 的 Linux 主目录](https://learn.microsoft.com/zh-cn/windows/wsl/filesystems) 下克隆仓库。Rust、LLVM 和 QEMU 都安装在 Ubuntu 内。

**Windows（WSL 2）和 Ubuntu 24.04 共用步骤**

```bash
cd ~
sudo apt update
sudo apt install git curl ca-certificates build-essential python3 qemu-system-arm qemu-efi-aarch64 llvm
```

如果 Ubuntu 内尚未安装 [rustup](https://rust-lang.org/tools/install/)，运行以下命令并选择默认安装选项。完成后继续第 2 步。

```bash
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
source "$HOME/.cargo/env"
```

**macOS（Apple Silicon，Homebrew）**

先安装 [rustup](https://rustup.rs/)，再安装以下依赖。

```bash
brew install git python qemu llvm
```

### 2. 获取源码并配置 Rust

已有源码可跳过前两行，在仓库根目录执行其余命令。内核用 stable 编译为 UEFI 程序，libOS 由 `libos/rust-toolchain.toml` 选择 nightly。

```bash
git clone https://github.com/Vel044/exokernel.git
cd exokernel
rustup toolchain install stable nightly
rustup override set stable
rustup target add --toolchain stable aarch64-unknown-uefi
rustup target add --toolchain nightly aarch64-unknown-none
```

### 3. 启动并检查结果

**macOS** 默认从 `/opt/homebrew/share/qemu/` 读取固件。

```bash
python3 scripts/test_dtb_handoff.py --cases system
```

**Windows（WSL 2）和 Ubuntu 24.04** 在 Ubuntu 终端中使用 [qemu-efi-aarch64 提供的固件](https://packages.ubuntu.com/noble-updates/all/qemu-efi-aarch64/filelist)。脚本默认使用 TCG 软件模拟 AArch64，无需 KVM。

```bash
python3 scripts/test_dtb_handoff.py --cases system \
  --code /usr/share/AAVMF/AAVMF_CODE.fd \
  --vars /usr/share/AAVMF/AAVMF_VARS.fd
```

看到 **`PASS system`** 表示自检通过，脚本会自动关闭 QEMU。首次编译可能需要几分钟，运行时没有图形窗口。`REPORT=` 后是本次报告目录，可在其中查看 `system/build.log`（编译）、`system/qemu.log`（模拟器）和 `system/serial.log`（内核与 libOS 输出）。

若串口日志仍在输出但脚本提示「等待场景成功退出」超时，可在 `--cases system` 后加上 `--timeout 300` 重试。以上流程已在 macOS 上实测，Windows（WSL 2）和 Ubuntu 步骤待实机验证。

## 目录与职责

| 目录 | 内容 | 初次协作是否需要 |
| --- | --- | --- |
| `abi/` | EL0/EL1 共享结构、系统调用编号与约定 | 必读 |
| `kernel/src/` | 启动、资源保护、内存、GIC、线程与调度 | 先读资源及系统调用路径 |
| `libos/src/kernel_api/` | Frame、Notification、线程等接口封装 | 按样例阅读 |
| `libos/src/runtime/` | SVC 封装、日志、USB Future 执行器 | 必读相关部分 |
| `libos/src/drivers/` | xHCI、DMA、USB 串口、UVC、virtio-blk 等第一方适配 | 驱动协作主入口 |
| `libos/src/apps/` | UART 回显、设备验收和机器人应用策略 | UART 是入门例子 |
| `libos/src/fs/` | ext4 读取与采集文件处理 | 后续扩展 |
| `libos/vendor/` | 第三方源码快照及其许可证 | 查具体协议实现时阅读 |
| `platform/`、`qemu/` | 设备树快照、启动配置和脚本 | 运行时阅读 |
| `act-runtime/`、`act-kernels-acl/` | ACT 推理与可选计算库适配 | 第一阶段可跳过 |
| `scripts/`、`experiment/` | 数据准备、实验与已有结果 | 按需 |

当前 UART 使用 PL011 库；xHCI 使用 CrabUSB；virtio-blk 使用 virtio-drivers；ext4 读取使用 ext4-view。USB 串口和 UVC 位于 xHCI 之上，ext4 位于块设备之上，不能把这些层当成同一种驱动迁移对象。

## DTB 与设备发现（ABI v13）

完整 DTB 只读交给 libOS，EL0 在 `libos/src/drivers/dtb.rs` 解析设备，生成
`drivers/platform.rs::DeviceInfo`。`UserBootInfo` 只传 DTB VA、有效长度和 CPU 数。
内核不解析设备树节点；启动所需 GIC/Timer/CPU、诊断 UART 及初始设备授权由
`kernel/src/resource/resources.rs` 的 QEMU/Pi5 配置提供。设备树可见性不代表
访问授权，`MAP_MMIO` 和 `IRQ_BIND` 仍检查权限。新板卡/拓扑变化要更新平台配置。
详情见 [启动交接与内存说明](docs/Stack和Heap和Userbootinfo.md#2当前的userbootinfo)。
已有 UserBootInfo SVG/PPT 为 v12 讲解材料，设备字段图与当前 ABI 不同。

## 手动构建与串口交互（macOS）

ACT 运行时及所需 ACL 微内核源码已包含在 `vendor/rutorch/`，构建不再依赖相邻
`rutorch` 仓库。快照来源和摘要记录在 `vendor/rutorch/manifest.json`，可用
`python3 scripts/sync_rutorch_runtime.py --verify` 检查。模型、数据盘、EFI/ELF、
编译日志和测试生成物不纳入 Git；实际 ACT 测试仍需另行准备模型与观测数据。

完成上面的环境配置后，如需实时查看串口输出，可用 `qemu/run.sh`。它依赖 macOS 的 `hdiutil`，并会自动调用 `build.sh`。默认场景是 `scservo`，请显式指定无外设场景。只想编译时可单独执行以下命令。

```bash
LIBOS_APP=system-smoke bash build.sh
```

构建先产生 `libos/libos.elf`，再将其嵌入 `target/aarch64-unknown-uefi/debug/BOOTAA64.efi`。这两个文件是生成物，不需要从其他开发者处复制。

首次交互运行前安装 `mtools` 并创建 FAT 启动盘。已有启动盘会保留。

```bash
brew install mtools
if [ ! -e qemu/esp.img ]; then
  mkfile -n 64m qemu/esp.img
  mformat -i qemu/esp.img -F ::
  mmd -i qemu/esp.img ::/EFI ::/EFI/BOOT
fi
LIBOS_APP=system-smoke QEMU_USB_MODE=none QEMU_SUDO=0 bash qemu/run.sh
```

看到 `[libos] Robot thread integration passed` 和 `[exo] EL0 exit code=0x0000000000000000` 后，按 Ctrl+C 退出 QEMU。若提示找不到固件，请检查 `qemu/config.sh` 的 EDK2 路径。

UART 接口演示：

```bash
LIBOS_APP=uart-echo QEMU_USB_MODE=none QEMU_SUDO=0 bash qemu/run.sh
```

看到 `[libos] UART echo ready` 后输入字符，观察回显。这个例子覆盖 MMIO 和 IRQ，**不覆盖 DMA**。USB 模拟串口可另选 `LIBOS_APP=usb-echo QEMU_USB_MODE=ftdi`；UVC 和机器人应用另需真实设备/数据准备。完整场景映射以 `scripts/libos_features.sh` 为准。


## 回归验证

项目使用浮动 nightly，复现实验时请记录 `rustc +stable -Vv`、`rustc +nightly -Vv` 和 `qemu-system-aarch64 --version`。Pi 5 构建入口见 `build_pi5.sh`。

2026-10-20 验证：19 个受支持场景编译、IDE 检查、12 个宿主单元测试、9 组 QEMU
运行测试，以及 portable/ACL 各 5 组 ACT 正确性测试通过（共比较 6000 个动作值）。
暂存源码导出到独立目录后，离线构建及 TCG/HVF 的 system/process 测试也通过。
Pi5 仅完成编译和设备树解析检查；真实 UVC/舵机、机器人运动及 ACT 长稳/性能基准未运行。
详细结果见 [验证记录](docs/validation/2026-10-20.json)。

```bash
cargo test --manifest-path tools/dtb-check/Cargo.toml
python3 scripts/sync_rutorch_runtime.py --verify
python3 scripts/test_dtb_handoff.py --hvf
```

QEMU 测试使用独立临时启动盘和虚拟外设，结果保存在 `target/dtb-regression/`，
不会使用真实机器人。`--hvf` 仅适用于 Apple Silicon；其他宿主省略该选项，并用
`--code`、`--vars` 指定本机 AArch64 EDK2 固件。覆盖固件 DTB/内嵌 DTB、映射
保护、独立 VSpace、UART、USB 串口、USB Hub 和 USB/调度并发。

ACT 正确性另用 `scripts/run_act_release.py --provider portable --case 000 --phase correctness`；
需要另行准备模型、五组冻结观测及 PyTorch golden，并为 ELF 审计配置 `READELF` 和 `NM`。
`--provider acl` 还需要 AArch64 C++ 交叉编译器。该入口只运行推理，不访问真实机械臂。

## 阅读与协作

- [驱动协作入口与第一阶段产出](docs/驱动移植/README.md)
- [LiteEth 原 Linux C 驱动的 EL0 移植与收发验收](docs/LiteEth/移植实现与验收.md)
- [LiteEth AI 定向翻译 Rust 驱动实验汇报](docs/LiteEth/AI定向翻译实验汇报.md)
- [目标侧接口与 UART / DMA 链路](docs/驱动移植/target-interfaces.md)
- [首次会议提纲](docs/驱动移植/meeting.md)
- [现有 Kernel 与 libOS 实现清单](docs/Kernel与LibOS模块实现清单.md)

修改第一方源码时遵守 [AGENTS.md](AGENTS.md) 的中文注释和分层要求。第三方组件保留各自许可证；当前仓库尚无统一的第一方开源许可证，后续应由维护者明确授权方式。不要把可公开访问等同于已授予任意再分发许可。

源码和文档直接维护在 `main` 分支。Fork 默认主线即可开始协作；生成的镜像、ELF 和临时运行日志不纳入版本管理。

Linux 驱动同名 Rust 封装与复用边界见 [49 项接口清单](docs/LiteEth/Linux同名接口.md)；LiteEth 原生 Rust 版已接入该层。

文档总入口：[文档索引](docs/文档索引.md)。逐项人工确认接口请填写 [接口语义确认表](docs/LiteEth/接口语义确认表.md) 的空白备注列。
