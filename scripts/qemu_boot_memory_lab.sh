#!/usr/bin/env bash
# CPU0 在六个观测点等待串口输入。每次实验使用独立 ESP、固件变量和串口记录。
set -euo pipefail
cd "$(dirname "$0")/.."
source qemu/config.sh
export PATH="$HOME/.cargo/bin:$PATH"
for tool in qemu-system-aarch64 mformat mmd mcopy; do
    command -v "$tool" >/dev/null || { echo "缺少工具 $tool" >&2; exit 1; }
done

lab_dir="$PWD/target/boot-memory-lab"
mkdir -p "$lab_dir"
run_dir=$(mktemp -d "$lab_dir/run.XXXXXX")
echo "本次实验目录 $run_dir"
LIBOS_APP=system-smoke LIBOS_ENABLE_XHCI=0 ./build.sh > "$run_dir/build.log" 2>&1 || {
    tail -50 "$run_dir/build.log" >&2; exit 1;
}
cargo build -p exokernel --target aarch64-unknown-uefi --features boot-memory-lab \
    --target-dir "$lab_dir/build" >> "$run_dir/build.log" 2>&1 || {
    tail -50 "$run_dir/build.log" >&2; exit 1;
}

dd if=/dev/zero of="$run_dir/esp.img" bs=1048576 count=32 2>/dev/null
mformat -i "$run_dir/esp.img" ::
mmd -i "$run_dir/esp.img" ::/EFI ::/EFI/BOOT
mcopy -i "$run_dir/esp.img" "$lab_dir/build/aarch64-unknown-uefi/debug/BOOTAA64.efi" ::/EFI/BOOT/BOOTAA64.EFI
cp "$QEMU_VARS_TEMPLATE" "$run_dir/vars.fd"
echo "看到 press n 后按小写 n。Ctrl-a c 切换 monitor，Ctrl-a x 退出。"
exec qemu-system-aarch64 -accel tcg -machine "$QEMU_MACHINE" -cpu "$QEMU_CPU" -smp 4 -m "$QEMU_MEMORY" \
    -drive "if=pflash,format=raw,unit=0,readonly=on,file=$QEMU_CODE" \
    -drive "if=pflash,format=raw,unit=1,file=$run_dir/vars.fd" \
    -drive "if=none,id=esp,format=raw,file=$run_dir/esp.img" -device virtio-blk-device,drive=esp,bootindex=0 \
    -nic none -display none -no-reboot \
    -chardev "stdio,id=console,mux=on,signal=off,logfile=$run_dir/console.log" \
    -serial chardev:console -mon chardev=console,mode=readline
