#!/usr/bin/env python3
"""在隔离的 QEMU TCG 实例中验证 EFI 到 EL0 的寄存器和 DTB 交接。

不构建镜像。默认从 target/aarch64-unknown-uefi/debug 读取 EFI 和配套 PDB。
EFI、PDB、固件变量、ESP 和串口日志各自保留原文件，运行文件放在临时目录。
"""

import argparse
import hashlib
import os
from pathlib import Path
import re
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parent.parent
USER_BOOT_INFO_VA = 0x40200000
USER_DTB_VA = 0x40201010
MAX_DTB = 2 * 1024 * 1024
ERET = 0xD69F03E0
MOV_X20_X0 = 0xAA0003F4
REQUIRED = (
    "primary_entry",
    "init_kernel_el",
    "init_kernel_el_eret",
    "el1_entry",
    "__enable_mmu",
    "idmap_enabled",
    "init_idmap_pg_dir",
    "early_init_stack",
    "start_kernel",
    "el0_eret",
)


def require(condition, message):
    if not condition:
        raise AssertionError(message)


def run(*args, **kwargs):
    return subprocess.run(args, check=True, **kwargs)


def config():
    # 使用仓库自己的 QEMU 配置，避免与日常启动所选固件和 CPU 不一致。
    output = subprocess.check_output(
        [
            "bash",
            "-c",
            'source "$1"; printf "%s\\n" "$QEMU_MACHINE" "$QEMU_CPU" '
            '"$QEMU_MEMORY" "$QEMU_CODE" "$QEMU_VARS_TEMPLATE"',
            "bash",
            str(ROOT / "qemu/config.sh"),
        ],
        text=True,
    ).splitlines()
    require(len(output) == 5 and all(output), "qemu/config.sh 缺少必要配置")
    return output


def tool(name, fallback):
    executable = shutil.which(name)
    if not executable and Path(fallback).is_file():
        executable = fallback
    if not executable:
        raise RuntimeError(f"找不到 {name}，请安装 LLVM 并加入 PATH")
    return executable


def image_metadata(efi, pdb):
    """校验 EFI 和 PDB 是否匹配，并将 PDB 节号加偏移转换为 RVA。"""
    data = efi.read_bytes()
    require(data[:2] == b"MZ", "EFI 镜像没有 DOS 签名")
    pe = struct.unpack_from("<I", data, 0x3C)[0]
    require(data[pe : pe + 4] == b"PE\0\0", "EFI 镜像没有 PE 签名")
    nsections = struct.unpack_from("<H", data, pe + 6)[0]
    optional_size = struct.unpack_from("<H", data, pe + 20)[0]
    entry_rva = struct.unpack_from("<I", data, pe + 40)[0]
    section_start = pe + 24 + optional_size
    sections = []
    for index in range(nsections):
        section = section_start + index * 40
        virtual_size, rva, raw_size, raw_offset = struct.unpack_from("<IIII", data, section + 8)
        sections.append((rva, virtual_size, raw_offset, raw_size))

    def bytes_at_rva(rva, length):
        for start, _virtual_size, raw, raw_size in sections:
            if start <= rva and rva + length <= start + raw_size:
                return data[raw + rva - start : raw + rva - start + length]
        raise ValueError(f"RVA {rva:#x} 不在 EFI 文件中的有效区段")

    entry_offset = next(
        raw + entry_rva - start
        for start, _virtual_size, raw, raw_size in sections
        if start <= entry_rva and entry_rva + 16 <= start + raw_size
    )

    pdbutil = tool("llvm-pdbutil", "/opt/homebrew/opt/llvm/bin/llvm-pdbutil")
    readobj = tool("llvm-readobj", "/opt/homebrew/opt/llvm/bin/llvm-readobj")
    pdb_summary = subprocess.check_output([pdbutil, "dump", "-summary", str(pdb)], text=True)
    efi_debug = subprocess.check_output([readobj, "--coff-debug-directory", str(efi)], text=True)
    p_guid = re.search(r"GUID:\s*\{([A-Fa-f0-9-]+)\}", pdb_summary)
    e_guid = re.search(r"PDBGUID:\s*\{([A-Fa-f0-9-]+)\}", efi_debug)
    p_age = re.search(r"Age:\s*(\d+)", pdb_summary)
    e_age = re.search(r"PDBAge:\s*(\d+)", efi_debug)
    require(p_guid and e_guid and p_age and e_age, "无法读取 EFI/PDB 的 GUID 和版本")
    require(
        p_guid.group(1).upper() == e_guid.group(1).upper() and p_age.group(1) == e_age.group(1),
        "EFI 与 PDB 不匹配，请使用同一次构建生成的文件",
    )

    publics = subprocess.check_output([pdbutil, "dump", "-publics", str(pdb)], text=True)
    symbols = {}
    pattern = re.compile(r"S_PUB32[^\n]*`([^`]+)`\s*\n[^\n]*addr = (\d+):(\d+)")
    for match in pattern.finditer(publics):
        name, segment, offset = match.groups()
        if name not in REQUIRED:
            continue
        segment, offset = int(segment), int(offset)
        require(1 <= segment <= len(sections), f"符号 {name} 的区段编号无效")
        symbols[name] = sections[segment - 1][0] + offset
    missing = sorted(set(REQUIRED) - symbols.keys())
    require(not missing, f"PDB 缺少启动阶段符号: {', '.join(missing)}")

    # libOS ELF 通过 include_bytes! 嵌入 PE。loader 直接使用 e_entry 作为用户 VA。
    entries = set()
    offset = 0
    while True:
        offset = data.find(b"\x7fELF\x02\x01", offset)
        if offset < 0:
            break
        if offset + 64 <= len(data):
            typ, machine = struct.unpack_from("<HH", data, offset + 16)
            entry = struct.unpack_from("<Q", data, offset + 24)[0]
            ehsize, phentsize, phnum = struct.unpack_from("<HHH", data, offset + 52)
            if typ in (2, 3) and machine == 183 and ehsize == 64 and phentsize >= 56 and phnum:
                entries.add(entry)
        offset += 4
    require(entries, "EFI 内未找到 AArch64 libOS ELF，无法校验 EL0 入口")
    image_size = struct.unpack_from("<I", data, pe + 24 + 56)[0]
    return data, entry_rva, bytes_at_rva(entry_rva, 16), symbols, entries, entry_offset, image_size


class Rsp:
    """最小 GDB 远程协议客户端，操作当前 QEMU CPU 的寄存器和内存。"""

    def __init__(self, path, timeout):
        self.socket = socket.socket(socket.AF_UNIX)
        self.socket.settimeout(timeout)
        self.socket.connect(str(path))
        self.command("qSupported:qXfer:features:read+")
        self.command("Hg1")
        self.regs = {}
        index = 0
        for filename in re.findall(r'href="([^"]+)"', self.xml("target.xml")):
            for tag in re.findall(r"<reg [^>]+>", self.xml(filename)):
                fields = dict(re.findall(r'(\w+)="([^"]*)"', tag))
                index = int(fields.get("regnum", index))
                self.regs[fields["name"].lower()] = index
                index += 1

    def command(self, command):
        packet = command.encode()
        self.socket.sendall(b"$" + packet + b"#" + f"{sum(packet) % 256:02x}".encode())
        return self.receive()

    def receive(self):
        while True:
            while True:
                first = self.socket.recv(1)
                require(first, "QEMU 已关闭 GDB 连接")
                if first == b"$":
                    break
            payload = bytearray()
            while (byte := self.socket.recv(1)) != b"#":
                require(byte, "QEMU 已关闭 GDB 连接")
                payload.extend(byte)
            check = bytearray()
            while len(check) < 2:
                part = self.socket.recv(2 - len(check))
                require(part, "QEMU 在返回校验和时关闭 GDB 连接")
                check.extend(part)
            require(int(check, 16) == sum(payload) % 256, "GDB 响应校验失败")
            self.socket.sendall(b"+")
            if payload.startswith(b"O") and payload != b"OK":
                print(bytes.fromhex(payload[1:].decode()).decode(errors="replace"), end="")
                continue
            return payload.decode()

    def run_briefly(self, seconds):
        # 临时镜像入口为原地循环。运行一小段时间后中断，以实际 PC 发现装载地址。
        self.socket.sendall(b"$c#63")
        time.sleep(seconds)
        self.socket.sendall(b"\x03")
        result = self.receive()
        require(result.startswith(("T", "S")), f"中断 QEMU 失败: {result}")
        self.command("Hg1")

    def write(self, address, data):
        result = self.command(f"M{address:x},{len(data):x}:{data.hex()}")
        require(result == "OK", f"恢复 EFI 入口指令失败: {result}")

    def threads(self):
        threads = []
        response = self.command("qfThreadInfo")
        while response.startswith("m"):
            threads.extend(item for item in response[1:].split(",") if item)
            response = self.command("qsThreadInfo")
        return threads

    def xml(self, filename):
        data = ""
        while True:
            result = self.command(f"qXfer:features:read:{filename}:{len(data):x},800")
            require(result[:1] in ("m", "l"), f"无法读取 GDB 寄存器定义 {filename}")
            data += result[1:]
            if result[0] == "l":
                return data

    def reg(self, name):
        require(name in self.regs, f"QEMU 未导出寄存器 {name}")
        value = self.command(f"p{self.regs[name]:x}")
        require(not value.startswith("E") and "x" not in value, f"读取 {name} 失败: {value}")
        return int.from_bytes(bytes.fromhex(value), "little")

    def mem(self, address, length):
        chunks = []
        for offset in range(0, length, 1024):
            size = min(1024, length - offset)
            result = self.command(f"m{address + offset:x},{size:x}")
            require(not result.startswith("E"), f"读取 {address + offset:#x} 失败: {result}")
            chunk = bytes.fromhex(result)
            require(len(chunk) == size, f"读取 {address + offset:#x} 的数据不完整")
            chunks.append(chunk)
        return b"".join(chunks)

    def break_at(self, address, enable=True):
        action = "Z" if enable else "z"
        result = self.command(f"{action}1,{address:x},4")
        require(result == "OK", f"断点 {address:#x} 设置或清除失败: {result}")

    def resume(self, address=None, step=False):
        if address is not None and not step:
            self.break_at(address)
        response = self.command("s" if step else "c")
        require(response.startswith(("T", "S")), f"QEMU 未正常停止: {response}")
        self.command("Hg1")
        pc = self.reg("pc")
        if address is not None:
            require(pc == address, f"预期停止在 {address:#x}，实际 PC={pc:#x}，响应={response}")
            if not step:
                self.break_at(address, False)
        return pc

    def level(self):
        return (self.reg("cpsr") >> 2) & 3


def find_efi_load(gdb, efi_bytes, entry_rva, entry_bytes, blr):
    # EDK2 在加载应用后用此调用点执行 EFI 入口。可用参数覆盖不同固件构建。
    for _ in range(500):
        gdb.resume(blr)
        # 在固件运行后再读取：QEMU 刚复位时，该 RAM 位置尚未装载 EDK2 代码。
        require(struct.unpack("<I", gdb.mem(blr, 4))[0] == 0xD63F0040,
                f"固件调用点 {blr:#x} 不是 blr x2，请通过 --firmware-blr 指定")
        entry = gdb.reg("x2")
        if entry >= entry_rva and (entry - entry_rva) % 4096 == 0:
            if gdb.mem(entry, len(entry_bytes)) == entry_bytes:
                base = entry - entry_rva
                require(gdb.mem(base, 2) == b"MZ", "计算出的镜像基址没有 MZ 签名")
                print(f"EFI 入口 {entry:#x}，镜像基址 {base:#x}")
                return base
        gdb.resume(step=True)
    raise RuntimeError("未在固件入口调用中找到目标 EFI 镜像")


def find_parked_efi_load(gdb, entry_rva, entry_bytes, timeout):
    # 临时 ESP 将入口第一条指令换成 AArch64 `b .`。找到循环后通过 GDB
    # 还原原指令，之后主核从真正入口开始运行，不依赖 EDK2 内部的调用地址。
    marker = struct.pack("<I", 0x14000000)
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        gdb.run_briefly(0.25)
        pc = gdb.reg("pc")
        if pc < entry_rva or (pc - entry_rva) % 4096:
            continue
        if gdb.mem(pc, 16) != marker + entry_bytes[4:]:
            continue
        base = pc - entry_rva
        if gdb.mem(base, 2) != b"MZ":
            continue
        gdb.write(pc, entry_bytes[:4])
        require(gdb.mem(pc, 16) == entry_bytes, "EFI 入口指令恢复校验失败")
        print(f"EFI 入口 {pc:#x}，镜像基址 {base:#x}；已恢复入口原指令")
        return base
    raise RuntimeError("等待固件启动 EFI 镜像超时")


def walk_mapping(gdb, root, address, *, identity=True):
    """从 39 位 VA 的 L1 开始查表，返回映射 PA 和最终描述符。"""
    mask = 0x0000FFFFFFFFF000
    table = root
    for level, shift in ((1, 30), (2, 21), (3, 12)):
        entry_address = table + ((address >> shift) & 0x1FF) * 8
        desc = int.from_bytes(gdb.mem(entry_address, 8), "little")
        kind = desc & 3
        require(kind != 0, f"VA {address:#x} 的 L{level} 项无效")
        if level < 3 and kind == 3:
            table = desc & mask
            continue
        require((level < 3 and kind == 1) or (level == 3 and kind == 3),
                f"VA {address:#x} 的 L{level} 描述符类型无效: {desc:#x}")
        offset_mask = (1 << shift) - 1
        pa = (desc & mask & ~offset_mask) | (address & offset_mask)
        if identity:
            require(pa == address, f"VA {address:#x} 未恒等映射，翻译为 {pa:#x}")
        require(desc & (1 << 10), f"VA {address:#x} 未设置访问标志 AF")
        return pa, desc, level
    raise AssertionError(f"VA {address:#x} 未找到叶表项")


def check_registers(gdb, base, symbols, elf_entries, image_size):
    address = lambda name: base + symbols[name]
    gdb.resume(address("primary_entry"))
    require(gdb.level() == 2, "primary_entry 未在 EL2 执行")
    fdt = gdb.reg("x0")
    require(all(gdb.reg(f"x{i}") == 0 for i in (1, 2, 3)), "primary_entry 的 x1–x3 未清零")
    header = gdb.mem(fdt, 8)
    magic, fdt_size = struct.unpack(">II", header)
    require(magic == 0xD00DFEED and 40 <= fdt_size <= MAX_DTB, "入口 DTB 头部无效")
    fdt_bytes = gdb.mem(fdt, fdt_size)
    print(f"PASS primary_entry EL2 x0=DTB {fdt:#x} x1–x3=0，DTB {fdt_size} 字节")

    gdb.resume(address("init_kernel_el"))
    require(gdb.level() == 2 and gdb.reg("x21") == fdt, "init_kernel_el 未保留 DTB 地址")
    gdb.resume(address("init_kernel_el_eret"))
    require(gdb.level() == 2, "init_kernel_el 的 eret 前未在 EL2")
    require(struct.unpack("<I", gdb.mem(gdb.reg("pc"), 4))[0] == ERET, "init_kernel_el_eret 不是 eret")
    mode = gdb.reg("x0")
    target, spsr = gdb.reg("elr_el2"), gdb.reg("spsr_el2")
    require(target == address("el1_entry"), "ELR_EL2 未指向 el1_entry")
    require(spsr == 0x3C5, f"SPSR_EL2={spsr:#x}，预期 EL1h 且 DAIF 屏蔽")
    require(gdb.reg("sctlr_el1") & 1 == 0, "eret 前 SCTLR_EL1.M 未清零")
    require(gdb.reg("x21") == fdt and mode & 0xFFFFFFFF == 0xE12,
            f"eret 前 DTB 或启动模式不正确，x21={gdb.reg('x21'):#x}, x0={mode:#x}")
    require(mode >> 32 == (gdb.reg("hcr_el2") >> 34) & 1, "启动模式的 E2H 标志与硬件不符")
    require(gdb.reg("sp_el1") % 16 == 0, "SP_EL1 未按 16 字节对齐")
    # 此时 EL1 尚未启用 MMU，按物理地址读取将要使用的临时根，验证已经建表。
    walk_mapping(gdb, address("init_idmap_pg_dir"), target)
    walk_mapping(gdb, address("init_idmap_pg_dir"), gdb.reg("sp_el1") - 1)
    print(f"PASS eret 前 ELR_EL2={target:#x} SPSR_EL2={spsr:#x} SCTLR_EL1.M=0 x21={fdt:#x} x0={mode:#x}")

    gdb.resume(target, step=True)
    require(gdb.level() == 1, "eret 后未进入 EL1")
    require(struct.unpack("<I", gdb.mem(target, 4))[0] == MOV_X20_X0, "el1_entry 首指令不是 mov x20, x0")
    gdb.resume(target + 4, step=True)
    require(gdb.reg("x20") == mode and gdb.reg("x21") == fdt, "EL1 未保存启动模式或 DTB")
    print(f"PASS EL1 mov x20, x0，x20={mode:#x} x21={fdt:#x}")

    gdb.resume(address("__enable_mmu"))
    require(gdb.level() == 1, "__enable_mmu 未在 EL1 执行")
    gdb.resume(address("idmap_enabled"))
    temp_root = address("init_idmap_pg_dir")
    ttbr = gdb.reg("ttbr0_el1") & 0x0000FFFFFFFFF000
    require(gdb.reg("sctlr_el1") & 1 == 1, "临时页表启用后 SCTLR_EL1.M 未置位")
    require(ttbr == temp_root, f"临时根页表不匹配: TTBR0_EL1={ttbr:#x}, 预期={temp_root:#x}")
    require(gdb.reg("x21") == fdt, "启用临时页表后 DTB 指针丢失")
    print(f"PASS EL1 临时页表启用，TTBR0_EL1={ttbr:#x}")
    stack_base = address("early_init_stack")
    stack_top = gdb.reg("sp")
    require(base <= stack_base < stack_top <= base + image_size, "早期启动栈不在镜像内")
    # 逐个跨过 2 MiB 边界，验证整个镜像，另验证实际运行的代码和栈。
    probes = {base, base + image_size - 1, address("primary_entry"), stack_base, stack_top - 1}
    boundary = (base + (1 << 21) - 1) & ~((1 << 21) - 1)
    while boundary < base + image_size:
        probes.add(boundary)
        boundary += 1 << 21
    descriptors = {va: walk_mapping(gdb, temp_root, va) for va in sorted(probes)}
    require(descriptors[address("primary_entry")][1] & (1 << 53) == 0,
            "临时页表禁止 EL1 执行 primary_entry")
    require(descriptors[stack_top - 1][1] & (1 << 7) == 0,
            "临时页表将启动栈设为只读")
    print(f"PASS 遍历临时页表，镜像 [{base:#x}, {base + image_size:#x}) 和栈 "
          f"[{stack_base:#x}, {stack_top:#x}) 均恒等映射，代码可执行且栈可写")
    gdb.resume(address("start_kernel"))
    require(gdb.level() == 1, "start_kernel 未在 EL1 执行")
    require(gdb.reg("x0") == mode and gdb.reg("x1") == fdt, "Rust 入口参数不正确")

    gdb.resume(address("el0_eret"))
    require(gdb.level() == 1, "进入 EL0 前未在 EL1")
    require(struct.unpack("<I", gdb.mem(gdb.reg("pc"), 4))[0] == ERET, "el0_eret 不是 eret")
    formal_root = gdb.reg("ttbr0_el1") & 0x0000FFFFFFFFF000
    require(formal_root != 0 and formal_root != temp_root,
            f"正式根页表未替换临时根: {formal_root:#x}")
    entry = gdb.reg("elr_el1")
    require(entry in elf_entries, f"ELR_EL1={entry:#x} 不匹配嵌入 libOS ELF 的入口 {elf_entries}")
    # 当前仍在 EL1，页表本身恒等映射。逐页核对 EL0 副本与源树的物理隔离、AP 和 XN。
    for va in range(USER_BOOT_INFO_VA, USER_DTB_VA + fdt_size, 4096):
        pa, desc, level = walk_mapping(gdb, formal_root, va, identity=False)
        require(level == 3 and (desc >> 6) & 3 == 3, "启动页未使用 EL0 只读页映射")
        require((desc >> 53) & 3 == 3 and desc & (1 << 11), "启动页缺少 XN 或 nG")
        require(not fdt <= pa < fdt + MAX_DTB, "启动页错误复用了 EFI 的源树物理页")
    magic, version, size, cpus, reserved, extra = struct.unpack("<IHHIIQ", gdb.mem(USER_BOOT_INFO_VA, 24))
    require((magic, version, size, cpus, reserved) == (0x45584f42, 14, 24, 4, 0), "主信息页不符合 ABI v14")
    kind, length = struct.unpack("<QQ", gdb.mem(USER_BOOT_INFO_VA + 4096, 16))
    require(kind == 6 and length == extra == fdt_size + 16, "FDT 扩展块头或 extraLen 错误")
    print(f"PASS UserBootInfo v14，FDT id={kind} len={length}，独立只读页，PXN/UXN/nG 均已设置")
    threads = gdb.threads()
    checked = 0
    try:
        for thread in threads:
            # GDB 可能返回普通线程 ID，也可能返回 p进程.线程 格式。
            try:
                cpu_number = int(thread.rsplit(".", 1)[-1], 16)
            except ValueError:
                print(f"SKIP 无法识别 QEMU 线程 {thread}")
                continue
            if cpu_number == 1:
                continue
            if gdb.command(f"Hg{thread}") != "OK":
                print(f"SKIP 不能选择 QEMU CPU 线程 {thread}")
                continue
            secondary_root = gdb.reg("ttbr0_el1") & 0x0000FFFFFFFFF000
            require(secondary_root == formal_root and gdb.reg("sctlr_el1") & 1,
                    f"辅助核线程 {thread} 未启用正式根: {secondary_root:#x}")
            print(f"PASS 辅助核线程 {thread} TTBR0_EL1={secondary_root:#x}，MMU 已开启")
            checked += 1
    finally:
        require(gdb.command("Hg1") == "OK", "无法切回 QEMU 启动核")
    require(checked == 3, f"只核验了 {checked} 个辅助核，应为 3 个")
    gdb.resume(entry, step=True)
    require(gdb.level() == 0 and gdb.reg("x0") == USER_BOOT_INFO_VA,
            f"EL0 _start 状态不正确，EL={gdb.level()} x0={gdb.reg('x0'):#x}")
    user_fdt = gdb.mem(USER_DTB_VA, fdt_size)
    if user_fdt != fdt_bytes:
        first = next(i for i, (a, b) in enumerate(zip(user_fdt, fdt_bytes)) if a != b)
        raise AssertionError(f"EL0 DTB 与入口 DTB 不一致，首次差异偏移 {first:#x}")
    print(f"PASS EL0 _start={entry:#x} x0={USER_BOOT_INFO_VA:#x}，正式根={formal_root:#x}")
    print(f"PASS EL0 DTB {USER_DTB_VA:#x} 逐字节一致，SHA-256={hashlib.sha256(user_fdt).hexdigest()}")


def test_one(args, cfg, metadata, source):
    machine, cpu, memory, firmware, vars_template = cfg
    if source == "firmware":
        machine += ",acpi=off"
    with tempfile.TemporaryDirectory(prefix="exo-boot-test-", dir="/tmp") as directory:
        work = Path(directory)
        esp = work / "esp.img"
        with esp.open("wb") as stream:
            stream.truncate(64 * 1024 * 1024)
        run("mformat", "-i", str(esp), "::")
        run("mmd", "-i", str(esp), "::/EFI", "::/EFI/BOOT")
        data, entry_rva, entry_bytes, symbols, elf_entries, entry_offset, image_size = metadata
        if args.entry_discovery == "loop":
            parked = bytearray(data)
            parked[entry_offset:entry_offset + 4] = struct.pack("<I", 0x14000000)
            disk_efi = work / "parked.efi"
            disk_efi.write_bytes(parked)
        else:
            disk_efi = args.efi
        run("mcopy", "-i", str(esp), str(disk_efi), "::/EFI/BOOT/BOOTAA64.EFI")
        vars_path = work / "vars.fd"
        shutil.copyfile(vars_template, vars_path)
        socket_path = work / "gdb.sock"
        serial_path = work / "serial.log"
        qemu_log = work / "qemu.log"
        command = [
            args.qemu, "-accel", "tcg,thread=single", "-machine", machine,
            "-cpu", cpu, "-smp", "4", "-m", memory,
            "-drive", f"if=pflash,format=raw,unit=0,readonly=on,file={firmware}",
            "-drive", f"if=pflash,format=raw,unit=1,file={vars_path}",
            "-drive", f"if=none,id=esp,format=raw,file={esp}",
            "-device", "virtio-blk-device,drive=esp,bootindex=0",
            "-nic", "none", "-display", "none", "-no-reboot",
            "-serial", f"file:{serial_path}", "-monitor", "none", "-S",
            "-gdb", f"unix:{socket_path},server=on,wait=off",
        ]
        print(f"\n=== DTB 来源配置: {source} ({machine}) ===", flush=True)
        with qemu_log.open("wb") as output:
            process = subprocess.Popen(command, stdout=output, stderr=subprocess.STDOUT)
            try:
                deadline = time.monotonic() + args.timeout
                while not socket_path.exists():
                    require(process.poll() is None, "QEMU 在 GDB 连接前退出")
                    require(time.monotonic() < deadline, "等待 QEMU GDB 套接字超时")
                    time.sleep(0.05)
                gdb = Rsp(socket_path, args.timeout)
                if args.entry_discovery == "loop":
                    base = find_parked_efi_load(gdb, entry_rva, entry_bytes, args.timeout)
                else:
                    base = find_efi_load(gdb, data, entry_rva, entry_bytes, args.firmware_blr)
                check_registers(gdb, base, symbols, elf_entries, image_size)
                expected_source = "embedded QEMU" if source == "embedded" else "firmware"
                serial = serial_path.read_text(errors="replace")
                require(f"[exo] DTB source: {expected_source}" in serial,
                        f"串口未证实 DTB 来源为 {expected_source}")
                print(f"PASS 固件日志确认 DTB 来源 {expected_source}")
            except Exception:
                output.flush()
                if serial_path.exists():
                    print("\n--- QEMU 串口日志 ---", file=sys.stderr)
                    print(serial_path.read_text(errors="replace")[-8000:], file=sys.stderr)
                output.flush()
                print("\n--- QEMU 日志 ---", file=sys.stderr)
                print(qemu_log.read_text(errors="replace")[-4000:], file=sys.stderr)
                raise
            finally:
                process.terminate()
                try:
                    process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--efi", type=Path, default=ROOT / "target/aarch64-unknown-uefi/debug/BOOTAA64.efi")
    parser.add_argument("--pdb", type=Path, help="同次构建生成的 PDB，默认与 EFI 同名")
    parser.add_argument("--dtb-source", choices=("both", "embedded", "firmware"), default="both")
    parser.add_argument("--qemu", default="qemu-system-aarch64")
    parser.add_argument("--entry-discovery", choices=("loop", "blr"), default="loop",
                        help="默认在临时镜像入口设置自循环，发现装载地址后恢复原指令")
    parser.add_argument("--firmware-blr", type=lambda value: int(value, 0), default=0x4768D960,
                        help="EDK2 调用 EFI 入口的 blr x2 地址，可按固件构建覆盖")
    parser.add_argument("--timeout", type=float, default=120)
    args = parser.parse_args()
    args.efi = args.efi.resolve()
    args.pdb = (args.pdb or args.efi.with_suffix(".pdb")).resolve()
    require(args.efi.is_file() and args.pdb.is_file(), f"缺少 EFI 或 PDB: {args.efi}, {args.pdb}")
    for name in (args.qemu, "mformat", "mmd", "mcopy"):
        require(shutil.which(name), f"找不到 {name}")
    cfg = config()
    metadata = image_metadata(args.efi, args.pdb)
    print(f"EFI SHA-256={hashlib.sha256(metadata[0]).hexdigest()}")
    for source in (("embedded", "firmware") if args.dtb_source == "both" else (args.dtb_source,)):
        test_one(args, cfg, metadata, source)
    print("\n全部寄存器、页表与 DTB 检查通过")


if __name__ == "__main__":
    try:
        main()
    except (AssertionError, OSError, RuntimeError, ValueError, subprocess.CalledProcessError) as error:
        print(f"FAIL: {error}", file=sys.stderr)
        sys.exit(1)
