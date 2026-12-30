//! FDT 容器整理与 EFI 交接字段。只操作调用者提供的内存，不分配内存。
//!
//! 输出将保留区、结构块和字符串块紧凑排列，替换 /chosen 中已有的 EFI 字段。
//! 所有偏移、长度、节点深度均先检查，再访问源或目标，保证损坏输入不会越界。

use core::convert::TryInto;

pub const MAX_FDT_SIZE: usize = 2 * 1024 * 1024;
const HEADER: usize = 40;
const MAGIC: u32 = 0xd00d_feed;
const BEGIN_NODE: u32 = 1;
const END_NODE: u32 = 2;
const PROP: u32 = 3;
const NOP: u32 = 4;
const END: u32 = 9;
const NAMES: [&[u8]; 5] = [
    b"linux,uefi-system-table\0",
    b"linux,uefi-mmap-start\0",
    b"linux,uefi-mmap-size\0",
    b"linux,uefi-mmap-desc-size\0",
    b"linux,uefi-mmap-desc-ver\0",
];
const LENGTHS: [usize; 5] = [8, 8, 4, 4, 4];

/// EL1 读取到的 UEFI 系统表和内存图元数据；数组仍在 DTB 外。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EfiMemoryMap {
    pub system_table: u64,
    pub map_addr: u64,
    pub map_size: usize,
    pub desc_size: usize,
    pub desc_ver: u32,
}

fn add(a: usize, b: usize) -> Result<usize, &'static str> {
    a.checked_add(b).ok_or("FDT offset overflow")
}
fn align4(v: usize) -> Result<usize, &'static str> {
    Ok(add(v, 3)? & !3)
}
fn check(bytes: &[u8], start: usize, len: usize) -> Result<usize, &'static str> {
    let end = add(start, len)?;
    if end > bytes.len() {
        return Err("FDT data out of bounds");
    }
    Ok(end)
}
// 固件的内存属性与对齐方式不由此模块决定，逐字节 volatile 防止编译为未对齐宽访问。
fn byte(bytes: &[u8], pos: usize) -> u8 {
    unsafe { core::ptr::read_volatile(&bytes[pos]) }
}
fn get32(bytes: &[u8], pos: usize) -> Result<u32, &'static str> {
    check(bytes, pos, 4)?;
    Ok(u32::from_be_bytes([
        byte(bytes, pos),
        byte(bytes, pos + 1),
        byte(bytes, pos + 2),
        byte(bytes, pos + 3),
    ]))
}
fn get64(bytes: &[u8], pos: usize) -> Result<u64, &'static str> {
    Ok(((get32(bytes, pos)? as u64) << 32) | get32(bytes, add(pos, 4)?)? as u64)
}
fn write_byte(bytes: &mut [u8], pos: usize, value: u8) {
    unsafe { core::ptr::write_volatile(&mut bytes[pos], value) }
}
fn put32(bytes: &mut [u8], pos: usize, value: u32) -> Result<(), &'static str> {
    check(bytes, pos, 4)?;
    for (i, b) in value.to_be_bytes().iter().enumerate() {
        write_byte(bytes, pos + i, *b);
    }
    Ok(())
}
fn put64(bytes: &mut [u8], pos: usize, value: u64) -> Result<(), &'static str> {
    put32(bytes, pos, (value >> 32) as u32)?;
    put32(bytes, add(pos, 4)?, value as u32)
}
fn copy(
    dst: &mut [u8],
    dst_pos: usize,
    src: &[u8],
    src_pos: usize,
    n: usize,
) -> Result<(), &'static str> {
    check(dst, dst_pos, n)?;
    check(src, src_pos, n)?;
    for i in 0..n {
        write_byte(dst, dst_pos + i, byte(src, src_pos + i));
    }
    Ok(())
}
fn cstr_end(bytes: &[u8], start: usize, end: usize) -> Result<usize, &'static str> {
    if start >= end || end > bytes.len() {
        return Err("invalid FDT string offset");
    }
    let mut p = start;
    while p < end {
        if byte(bytes, p) == 0 {
            return Ok(p + 1);
        }
        p += 1;
    }
    Err("unterminated FDT string")
}
fn equals(bytes: &[u8], start: usize, end: usize, expected: &[u8]) -> bool {
    end.checked_sub(start) == Some(expected.len())
        && expected
            .iter()
            .enumerate()
            .all(|(i, b)| byte(bytes, start + i) == *b)
}
fn overlaps(a: usize, b: usize, c: usize, d: usize) -> bool {
    a < d && c < b
}

// FDT v16 没有 size_dt_struct 字段，受下一个数据块边界约束地查找 END。
fn v16_struct_end(bytes: &[u8], mut pos: usize, limit: usize) -> Result<usize, &'static str> {
    while add(pos, 4)? <= limit {
        let token = get32(bytes, pos)?;
        pos += 4;
        match token {
            BEGIN_NODE => pos = align4(cstr_end(bytes, pos, limit)?)?,
            PROP => {
                if add(pos, 8)? > limit {
                    return Err("invalid FDT property");
                }
                let len = get32(bytes, pos)? as usize;
                pos = align4(add(add(pos, 8)?, len)?)?;
            }
            END_NODE | NOP => {}
            END => return Ok(pos),
            _ => return Err("unknown FDT token"),
        }
        if pos > limit {
            return Err("FDT structure out of bounds");
        }
    }
    Err("unterminated FDT structure")
}

#[derive(Clone, Copy)]
struct Layout {
    total: usize,
    reserve: usize,
    reserve_end: usize,
    structure: usize,
    struct_end: usize,
    strings: usize,
    strings_end: usize,
    boot_cpu: u32,
}
fn layout(bytes: &[u8]) -> Result<Layout, &'static str> {
    if bytes.len() < HEADER || get32(bytes, 0)? != MAGIC {
        return Err("invalid FDT magic/header");
    }
    let total = get32(bytes, 4)? as usize;
    if total < HEADER || total > bytes.len() {
        return Err("invalid FDT size");
    }
    let struct_off = get32(bytes, 8)? as usize;
    let strings = get32(bytes, 12)? as usize;
    let reserve = get32(bytes, 16)? as usize;
    let version = get32(bytes, 20)?;
    let compatible = get32(bytes, 24)?;
    if version < 16 || compatible > 17 || compatible > version {
        return Err("unsupported FDT version");
    }
    let boot_cpu = get32(bytes, 28)?;
    let strings_len = get32(bytes, 32)? as usize;
    let struct_end = if version == 16 {
        if struct_off < HEADER || struct_off >= total {
            return Err("invalid FDT structure");
        }
        let mut limit = total;
        if strings > struct_off {
            limit = limit.min(strings);
        }
        if reserve > struct_off {
            limit = limit.min(reserve);
        }
        v16_struct_end(bytes, struct_off, limit)?
    } else {
        add(struct_off, get32(bytes, 36)? as usize)?
    };
    let struct_len = struct_end
        .checked_sub(struct_off)
        .ok_or("invalid FDT structure")?;
    let strings_end = add(strings, strings_len)?;
    if struct_off < HEADER
        || struct_off % 4 != 0
        || struct_len % 4 != 0
        || struct_end > total
        || strings < HEADER
        || strings_end > total
        || reserve < HEADER
        || reserve % 8 != 0
        || reserve >= total
        || overlaps(struct_off, struct_end, strings, strings_end)
    {
        return Err("invalid FDT block layout");
    }
    let mut p = reserve;
    loop {
        if add(p, 16)? > total {
            return Err("unterminated FDT reserve map");
        }
        let a = get64(bytes, p)?;
        let n = get64(bytes, p + 8)?;
        p += 16;
        if a == 0 && n == 0 {
            break;
        }
    }
    if overlaps(reserve, p, struct_off, struct_end) || overlaps(reserve, p, strings, strings_end) {
        return Err("overlapping FDT blocks");
    }
    Ok(Layout {
        total,
        reserve,
        reserve_end: p,
        structure: struct_off,
        struct_end,
        strings,
        strings_end,
        boot_cpu,
    })
}
fn name_index(src: &[u8], begin: usize, end: usize) -> Option<usize> {
    NAMES.iter().position(|s| equals(src, begin, end, s))
}
struct Output<'a> {
    bytes: &'a mut [u8],
    pos: usize,
}
impl Output<'_> {
    fn u32(&mut self, v: u32) -> Result<(), &'static str> {
        put32(self.bytes, self.pos, v)?;
        self.pos = add(self.pos, 4)?;
        Ok(())
    }
    fn u64(&mut self, v: u64) -> Result<(), &'static str> {
        put64(self.bytes, self.pos, v)?;
        self.pos = add(self.pos, 8)?;
        Ok(())
    }
    fn raw(&mut self, src: &[u8], at: usize, len: usize) -> Result<(), &'static str> {
        copy(self.bytes, self.pos, src, at, len)?;
        self.pos = add(self.pos, len)?;
        Ok(())
    }
    fn properties(&mut self, offsets: &[u32; 5], system: u64) -> Result<(), &'static str> {
        for i in 0..5 {
            self.u32(PROP)?;
            self.u32(LENGTHS[i] as u32)?;
            self.u32(offsets[i])?;
            if LENGTHS[i] == 8 {
                self.u64(if i == 0 { system } else { 0 })?;
            } else {
                self.u32(0)?;
            }
        }
        Ok(())
    }
    fn chosen(&mut self, offsets: &[u32; 5], system: u64) -> Result<(), &'static str> {
        self.u32(BEGIN_NODE)?;
        let name = b"chosen\0\0";
        self.raw(name, 0, name.len())?;
        self.properties(offsets, system)?;
        self.u32(END_NODE)
    }
}

/// 从完整设备树生成紧凑副本，并为最终 EFI 内存图预留固定长度属性。
pub fn update_fdt(src: &[u8], dst: &mut [u8], system: u64) -> Result<usize, &'static str> {
    if system == 0 {
        return Err("invalid EFI system table");
    }
    let l = layout(src)?;
    let reserve_len = l.reserve_end - l.reserve;
    let structure = align4(add(HEADER, reserve_len)?)?;
    if structure > dst.len() {
        return Err("FDT output too small");
    }
    copy(dst, HEADER, src, l.reserve, reserve_len)?;
    let orig_string_len = l.strings_end - l.strings;
    let mut name_offsets = [0u32; 5];
    let mut string_len = orig_string_len;
    for i in 0..5 {
        name_offsets[i] = string_len.try_into().map_err(|_| "FDT strings too large")?;
        string_len = add(string_len, NAMES[i].len())?;
    }
    let mut out = Output {
        bytes: dst,
        pos: structure,
    };
    let mut pos = l.structure;
    let mut depth = 0usize;
    let mut root_seen = false;
    let mut chosen_seen = false;
    let mut in_chosen = false;
    let mut ended = false;
    while pos < l.struct_end {
        let start = pos;
        let token = get32(src, pos)?;
        pos = add(pos, 4)?;
        match token {
            BEGIN_NODE => {
                let end = cstr_end(src, pos, l.struct_end)?;
                let next = align4(end)?;
                if next > l.struct_end {
                    return Err("invalid FDT node name");
                }
                if depth == 0 {
                    if root_seen || end - pos != 1 {
                        return Err("invalid FDT root");
                    }
                    root_seen = true;
                }
                let is_chosen = depth == 1 && equals(src, pos, end, b"chosen\0");
                if is_chosen {
                    if chosen_seen {
                        return Err("duplicate FDT chosen node");
                    }
                    chosen_seen = true;
                    in_chosen = true;
                }
                depth = add(depth, 1)?;
                out.raw(src, start, next - start)?;
                pos = next;
                if is_chosen {
                    out.properties(&name_offsets, system)?;
                }
            }
            END_NODE => {
                if depth == 0 {
                    return Err("unbalanced FDT node");
                }
                if depth == 1 && !chosen_seen {
                    out.chosen(&name_offsets, system)?;
                    chosen_seen = true;
                }
                if depth == 2 && in_chosen {
                    in_chosen = false;
                }
                depth -= 1;
                out.u32(token)?;
            }
            PROP => {
                if depth == 0 {
                    return Err("FDT property outside node");
                }
                let len = get32(src, pos)? as usize;
                let nameoff = get32(src, add(pos, 4)?)? as usize;
                let name = add(l.strings, nameoff)?;
                let name_end = cstr_end(src, name, l.strings_end)?;
                let value = add(pos, 8)?;
                let end = align4(add(value, len)?)?;
                if end > l.struct_end {
                    return Err("FDT property out of bounds");
                }
                let replace = depth == 2 && in_chosen && name_index(src, name, name_end).is_some();
                if !replace {
                    out.raw(src, start, end - start)?;
                }
                pos = end;
            }
            NOP => out.u32(token)?,
            END => {
                if depth != 0 || !root_seen {
                    return Err("invalid FDT end");
                }
                out.u32(token)?;
                ended = true;
                break;
            }
            _ => return Err("unknown FDT token"),
        }
    }
    if !ended || pos != l.struct_end {
        return Err("invalid FDT structure size");
    }
    let struct_end = out.pos;
    out.raw(src, l.strings, orig_string_len)?;
    for n in NAMES {
        out.raw(n, 0, n.len())?;
    }
    let total = out.pos;
    if total > MAX_FDT_SIZE {
        return Err("DTB exceeds EL0 window");
    }
    let d = &mut *out.bytes;
    put32(d, 0, MAGIC)?;
    put32(d, 4, total as u32)?;
    put32(d, 8, structure as u32)?;
    put32(d, 12, struct_end as u32)?;
    put32(d, 16, HEADER as u32)?;
    put32(d, 20, 17)?;
    put32(d, 24, 16)?;
    put32(d, 28, l.boot_cpu)?;
    put32(d, 32, string_len as u32)?;
    put32(d, 36, (struct_end - structure) as u32)?;
    Ok(total)
}

/// 找出所有交接属性的位置；验证节点、属性长度与边界，不修改输入。
fn fields(src: &[u8]) -> Result<(Layout, [usize; 5]), &'static str> {
    let l = layout(src)?;
    let mut found = [usize::MAX; 5];
    let mut pos = l.structure;
    let mut depth = 0usize;
    let mut root = false;
    let mut chosen = false;
    let mut inside = false;
    let mut ended = false;
    while pos < l.struct_end {
        let token = get32(src, pos)?;
        pos = add(pos, 4)?;
        match token {
            BEGIN_NODE => {
                let end = cstr_end(src, pos, l.struct_end)?;
                let next = align4(end)?;
                if next > l.struct_end {
                    return Err("invalid FDT node name");
                }
                if depth == 0 {
                    if root || end - pos != 1 {
                        return Err("invalid FDT root");
                    }
                    root = true;
                }
                if depth == 1 && equals(src, pos, end, b"chosen\0") {
                    if chosen {
                        return Err("duplicate FDT chosen node");
                    }
                    chosen = true;
                    inside = true;
                }
                depth = add(depth, 1)?;
                pos = next;
            }
            END_NODE => {
                if depth == 0 {
                    return Err("unbalanced FDT node");
                }
                if depth == 2 && inside {
                    inside = false;
                }
                depth -= 1;
            }
            PROP => {
                if depth == 0 {
                    return Err("FDT property outside node");
                }
                let len = get32(src, pos)? as usize;
                let offset = get32(src, add(pos, 4)?)? as usize;
                let name = add(l.strings, offset)?;
                let end = cstr_end(src, name, l.strings_end)?;
                let value = add(pos, 8)?;
                let next = align4(add(value, len)?)?;
                if next > l.struct_end {
                    return Err("FDT property out of bounds");
                }
                if depth == 2 && inside {
                    if let Some(i) = name_index(src, name, end) {
                        if len != LENGTHS[i] || found[i] != usize::MAX {
                            return Err("invalid/duplicate EFI FDT property");
                        }
                        found[i] = value;
                    }
                }
                pos = next;
            }
            NOP => {}
            END => {
                if depth != 0 || !root {
                    return Err("invalid FDT end");
                }
                ended = true;
                break;
            }
            _ => return Err("unknown FDT token"),
        }
    }
    if !ended || pos != l.struct_end || !chosen || found.contains(&usize::MAX) {
        return Err("missing EFI FDT properties");
    }
    Ok((l, found))
}

/// 在既有固定长度属性中回填内存图。无分配，重复调用可覆盖旧 MapKey 对应的数据。
pub fn update(
    src: &mut [u8],
    map_addr: u64,
    map_size: usize,
    desc_size: usize,
    desc_ver: u32,
) -> Result<(), &'static str> {
    if map_addr == 0
        || map_size == 0
        || desc_size == 0
        || map_size % desc_size != 0
        || map_addr.checked_add(map_size as u64).is_none()
    {
        return Err("invalid EFI memory map");
    }
    let ms: u32 = map_size
        .try_into()
        .map_err(|_| "EFI memory map too large")?;
    let ds: u32 = desc_size
        .try_into()
        .map_err(|_| "EFI descriptor too large")?;
    let (_, p) = fields(src)?;
    put64(src, p[1], map_addr)?;
    put32(src, p[2], ms)?;
    put32(src, p[3], ds)?;
    put32(src, p[4], desc_ver)
}
/// 解析有效的五个交接属性，检查 EFI 描述符数组的长度和步长。
pub fn read(src: &[u8]) -> Result<(usize, EfiMemoryMap), &'static str> {
    let (l, p) = fields(src)?;
    if l.total > MAX_FDT_SIZE {
        return Err("final DTB exceeds EL0 window");
    }
    let v = EfiMemoryMap {
        system_table: get64(src, p[0])?,
        map_addr: get64(src, p[1])?,
        map_size: get32(src, p[2])? as usize,
        desc_size: get32(src, p[3])? as usize,
        desc_ver: get32(src, p[4])?,
    };
    if v.system_table == 0
        || v.map_addr == 0
        || v.map_size == 0
        || v.desc_size == 0
        || v.map_size % v.desc_size != 0
        || v.map_addr.checked_add(v.map_size as u64).is_none()
    {
        return Err("invalid EFI handoff properties");
    }
    Ok((l.total, v))
}
