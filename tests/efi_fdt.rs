//! EFI DTB 交接逻辑的宿主机测试，不依赖固件或分配服务。
#[path = "../kernel/src/boot/handoff/fdt.rs"]
mod fdt;

fn u32be(buf: &mut Vec<u8>, x: u32) {
    buf.extend(x.to_be_bytes());
}
fn align4(buf: &mut Vec<u8>) {
    while buf.len() % 4 != 0 {
        buf.push(0);
    }
}
fn prop(buf: &mut Vec<u8>, name: u32, data: &[u8]) {
    u32be(buf, 3);
    u32be(buf, data.len() as u32);
    u32be(buf, name);
    buf.extend(data);
    align4(buf);
}
fn node(buf: &mut Vec<u8>, name: &str) {
    u32be(buf, 1);
    buf.extend(name.as_bytes());
    buf.push(0);
    align4(buf);
}
fn minimal(chosen: bool) -> Vec<u8> {
    let strings=b"model\0bootargs\0linux,uefi-system-table\0linux,uefi-mmap-start\0linux,uefi-mmap-size\0linux,uefi-mmap-desc-size\0linux,uefi-mmap-desc-ver\0";
    let mut s = Vec::new();
    node(&mut s, "");
    prop(&mut s, 0, b"test-board\0");
    if chosen {
        node(&mut s, "chosen");
        prop(&mut s, 6, b"root=test\0");
        prop(&mut s, 15, &[0x88; 8]);
        prop(&mut s, 39, &[0x77; 8]);
        prop(&mut s, 61, &[0x66; 4]);
        prop(&mut s, 82, &[0x55; 4]);
        prop(&mut s, 108, &[0x44; 4]);
        u32be(&mut s, 2);
    }
    node(&mut s, "serial@1000");
    prop(&mut s, 0, b"device\0");
    u32be(&mut s, 2);
    u32be(&mut s, 2);
    u32be(&mut s, 9);
    let structure = 72;
    let string_off = structure + s.len();
    let total = string_off + strings.len();
    let mut out = Vec::new();
    for v in [
        0xd00d_feed,
        total as u32,
        structure as u32,
        string_off as u32,
        40,
        17,
        16,
        3,
        strings.len() as u32,
        s.len() as u32,
    ] {
        u32be(&mut out, v);
    }
    out.extend(0x1000u64.to_be_bytes());
    out.extend(0x2000u64.to_be_bytes());
    out.extend([0u8; 16]);
    out.extend(s);
    out.extend(strings);
    out
}
fn build(src: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; fdt::MAX_FDT_SIZE];
    let size = fdt::update_fdt(src, &mut out, 0x13ffd0018).unwrap();
    out.truncate(size);
    out
}
fn be32(d: &[u8], n: usize) -> usize {
    u32::from_be_bytes(d[n..n + 4].try_into().unwrap()) as usize
}
fn apply(d: &mut [u8], a: u64, n: usize, s: usize, v: u32) {
    fdt::update(d, a, n, s, v).unwrap()
}

#[test]
fn qemu_embedded_fdt_build_read_and_retry() {
    let original = include_bytes!("../platform/qemu/qemu-virt.dtb");
    let mut d = build(original);
    assert!(d.len() <= fdt::MAX_FDT_SIZE);
    assert!(fdt::read(&d).is_err()); // 尚未收到最终内存图
    apply(&mut d, 0x13c56f040, 1680, 48, 1);
    let (len, m) = fdt::read(&d).unwrap();
    assert_eq!(len, d.len());
    assert_eq!(m.system_table, 0x13ffd0018);
    assert_eq!(m.map_addr, 0x13c56f040);
    assert_eq!((m.map_size, m.desc_size, m.desc_ver), (1680, 48, 1));
    apply(&mut d, 0x13c56e000, 1536, 48, 2);
    let (_, retry) = fdt::read(&d).unwrap();
    assert_eq!(retry.map_addr, 0x13c56e000);
    assert_eq!(
        (retry.map_size, retry.desc_size, retry.desc_ver),
        (1536, 48, 2)
    );
}
#[test]
fn existing_chosen_fields_replaced_and_other_properties_preserved() {
    let src = minimal(true);
    let mut d = build(&src);
    apply(&mut d, 0x42000000, 96, 48, 1);
    let (_, m) = fdt::read(&d).unwrap();
    assert_eq!(m.map_addr, 0x42000000);
    assert_eq!(m.system_table, 0x13ffd0018);
    assert!(d.windows(10).any(|s| s == b"root=test\0"));
    assert_eq!(&d[40..72], &src[40..72]); // 固件保留区不丢失
    let s = be32(&d, 8);
    let end = s + be32(&d, 36);
    assert!(!d[s..end].windows(8).any(|v| v == [0x88; 8])); // 旧交接数据已移除
}
#[test]
fn creates_missing_chosen_and_retains_other_nodes() {
    let src = minimal(false);
    let mut d = build(&src);
    apply(&mut d, 0x10000, 48, 48, 1);
    assert_eq!(fdt::read(&d).unwrap().1.map_addr, 0x10000);
    assert!(d.windows(12).any(|s| s == b"serial@1000\0"));
}
#[test]
fn malformed_inputs_are_rejected() {
    let src = minimal(true);
    let mut out = vec![0; fdt::MAX_FDT_SIZE];
    let mut wrong = src.clone();
    wrong[0] = 0;
    assert!(fdt::update_fdt(&wrong, &mut out, 1).is_err());
    let mut wrong = src.clone();
    wrong[16..20].copy_from_slice(&41u32.to_be_bytes());
    assert!(fdt::update_fdt(&wrong, &mut out, 1).is_err());
    let mut wrong = src.clone();
    wrong[72..76].copy_from_slice(&99u32.to_be_bytes());
    assert!(fdt::update_fdt(&wrong, &mut out, 1).is_err());
    let mut wrong = src.clone();
    wrong[32..36].copy_from_slice(&u32::MAX.to_be_bytes());
    assert!(fdt::update_fdt(&wrong, &mut out, 1).is_err());
    assert!(fdt::update_fdt(&src, &mut [0u8; 64], 1).is_err());
    for n in 0..src.len() {
        assert!(fdt::update_fdt(&src[..n], &mut out, 1).is_err());
    }
}
#[test]
fn update_is_repeatable_and_rejects_invalid_input_without_partial_write() {
    let mut d = build(&minimal(false));
    apply(&mut d, 0x10000, 48, 48, 1);
    let previous = d.clone();
    assert!(fdt::update(&mut d, 0x20000, 47, 48, 1).is_err());
    assert_eq!(d, previous);
    assert!(fdt::update(&mut d, u64::MAX - 10, 48, 48, 1).is_err());
    assert_eq!(d, previous);
    assert!(fdt::update(&mut d, 0x1000, (u32::MAX as usize) + 1, 1, 1).is_err());
    assert_eq!(d, previous);
}
#[test]
fn oversized_and_padded_source_compacts() {
    let mut src = minimal(false);
    src.resize(fdt::MAX_FDT_SIZE + 4096, 0);
    let n = src.len() as u32;
    src[4..8].copy_from_slice(&n.to_be_bytes());
    let d = build(&src);
    assert!(d.len() < 2048);
    assert!(fdt::update_fdt(&src, &mut vec![0; fdt::MAX_FDT_SIZE], 0).is_err());
    src[4..8].copy_from_slice(&(n + 1).to_be_bytes());
    assert!(fdt::update_fdt(&src, &mut vec![0; fdt::MAX_FDT_SIZE], 1).is_err());
}

#[test]
fn supports_fdt_v16_without_structure_size_header() {
    let mut src = minimal(true);
    src[20..24].copy_from_slice(&16u32.to_be_bytes());
    src[24..28].copy_from_slice(&16u32.to_be_bytes());
    // v16 的第 36 字节之后不属于头部，不能当 size_dt_struct 使用。
    src[36..40].copy_from_slice(&u32::MAX.to_be_bytes());
    let mut dst = build(&src);
    apply(&mut dst, 0x8000, 96, 48, 1);
    assert_eq!(fdt::read(&dst).unwrap().1.map_addr, 0x8000);
}

#[test]
fn final_size_limit_includes_chosen_and_excludes_extension_header() {
    // 用未被属性引用的合法字符串填充字符串表，强制最终紧凑树恰好占满 2 MiB。
    let mut src = minimal(false);
    let pad = fdt::MAX_FDT_SIZE - build(&src).len();
    let strings = be32(&src, 32);
    for extra in [pad, pad + 1] {
        src.resize(be32(&src, 12) + strings + extra, 0);
        let total = src.len() as u32;
        src[4..8].copy_from_slice(&total.to_be_bytes());
        src[32..36].copy_from_slice(&((strings + extra) as u32).to_be_bytes());
        let mut out = vec![0; fdt::MAX_FDT_SIZE];
        let result = fdt::update_fdt(&src, &mut out, 1);
        if extra == pad {
            assert_eq!(result, Ok(fdt::MAX_FDT_SIZE));
            apply(&mut out, 0x13cb40ff8, 96, 48, 1);
            let (len, map) = fdt::read(&out).unwrap();
            assert_eq!(len, fdt::MAX_FDT_SIZE);
            assert_eq!(map.map_addr, 0x13cb40ff8);
        } else {
            assert!(result.is_err());
        }
    }
}
