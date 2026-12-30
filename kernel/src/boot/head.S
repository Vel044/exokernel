// 固件退出启动服务后直接进入这里。关 MMU 的区间只执行汇编，不读写栈。
.section .text.head, "ax"
.balign 16
.global primary_entry
primary_entry:
    msr daifset, #0xf
    bl record_mmu_state
    bl preserve_boot_args

    // x22 是 16 字节对齐的新栈顶。固件直接交给 EL1 时先沿用其栈。
    adrp x22, early_init_stack
    add x22, x22, :lo12:early_init_stack
    add x22, x22, #{stack_pages}, lsl #12
    mrs x9, CurrentEL
    cmp x9, #8
    b.ne 1f
    msr spsel, #1
    mov sp, x22
1:
    mov x29, xzr
    bl __pi_create_init_idmap
    // x0..x1 为镜像首尾。入口已开启缓存时清理到一致点，涵盖页表与关翻译后的取指区。
    mrs x9, ctr_el0
    ubfx x9, x9, #16, #4
    mov x10, #4
    lsl x10, x10, x9
    cbnz x19, 2f
    // 若从不可缓存状态建表，先完成写入，再丢弃可能的推测性缓存行。
    dmb sy
1:
    dc ivac, x0
    add x0, x0, x10
    cmp x0, x1
    b.lo 1b
    b 3f
2:
    dc cvac, x0
    add x0, x0, x10
    cmp x0, x1
    b.lo 2b
3:
    dsb sy
    ic iallu
    dsb sy
    isb
    mov x0, x19
    bl init_kernel_el

.global el1_entry
el1_entry:
    mov x20, x0
    bl __cpu_setup
    b __primary_switch

.global record_mmu_state
record_mmu_state:
    mrs x9, CurrentEL
    cmp x9, #8
    b.ne 1f
    mrs x9, sctlr_el2
    b 2f
1:
    mrs x9, sctlr_el1
2:
    // 与 Linux 相同，M 和 C 同时为 1 才视为从可缓存的映射进入。
    and x19, x9, #1
    tbz x9, #2, 3f
    ret
3:
    mov x19, xzr
    ret

.global preserve_boot_args
preserve_boot_args:
    mov x21, x0
    adrp x9, boot_args
    add x9, x9, :lo12:boot_args
    stp x0, x1, [x9]
    stp x2, x3, [x9, #16]
    ret

.global init_kernel_el
init_kernel_el:
    adrp x11, vector_table_el1
    add x11, x11, :lo12:vector_table_el1
    ldr x12, ={sctlr}
    bic x12, x12, #1
    bic x12, x12, #4
    mov x13, #0x3c5
    mrs x9, CurrentEL
    cmp x9, #8
    b.ne init_el1

init_el2:
    // EL2 仅负责引导。关闭固件的 EL2 翻译后再改变 E2H，保持当前指令可按物理地址取出。
    adrp x9, vector_table_el2
    add x9, x9, :lo12:vector_table_el2
    msr vbar_el2, x9
    mrs x9, sctlr_el2
    bic x9, x9, #1
    bic x9, x9, #4
    msr sctlr_el2, x9
    isb
    // RW=1，TGE、IMO、FMO、AMO 和 VM 清零，EL1 运行 AArch64 并接收物理中断。
    mov x9, #(1 << 31)
    msr hcr_el2, x9
    isb
    mrs x9, hcr_el2
    mov x0, #{mode_el2}
    mov x10, #3
    tbz x9, #34, .Lnvhe

    // E2H 若固定为 1，EL1 系统寄存器须经 EL12 别名访问，计时器控制位也随之移动。
    orr x0, x0, #(1 << 32)
    msr S3_5_C1_C0_0, x12
    msr S3_5_C12_C0_0, x11
    lsl x10, x10, #10
    b .Ltimer
.Lnvhe:
    msr sctlr_el1, x12
    msr vbar_el1, x11
.Ltimer:
    msr cnthctl_el2, x10
    msr cntvoff_el2, xzr
    msr sp_el1, x22
    msr elr_el2, x30
    msr spsr_el2, x13
    isb
.global init_kernel_el_eret
init_kernel_el_eret:
    eret

init_el1:
    // HVF 直接从 EL1 进入，全程不碰 EL2 寄存器。通过同级异常返回统一为 EL1h。
    msr vbar_el1, x11
    msr elr_el1, x30
    msr spsr_el1, x13
    mov x0, #{mode_el1}
    msr sctlr_el1, x12
    isb
    eret

.global __cpu_setup
__cpu_setup:
    // 此时处于 EL1h。配置 SIMD 和临时根所用的地址宽度、页大小、属性索引。
    mov sp, x22
    mov x9, #(3 << 20)
    msr cpacr_el1, x9
    ldr x9, ={tcr}
    msr tcr_el1, x9
    ldr x9, ={mair}
    msr mair_el1, x9
    ldr x0, ={sctlr}
    ret

.global __primary_switch
__primary_switch:
    adrp x1, init_idmap_pg_dir
    add x1, x1, :lo12:init_idmap_pg_dir
    bl __enable_mmu
.global idmap_enabled
idmap_enabled:
    // 进入 Rust 时遵守 C 调用约定，完整模式和 DTB 分别作为第一、第二参数。
    mov x0, x20
    mov x1, x21
    b {start_kernel}

.global __enable_mmu
__enable_mmu:
    msr ttbr0_el1, x1
    isb
    tlbi vmalle1
    dsb sy
    isb
    msr sctlr_el1, x0
    isb
    ret
    .ltorg
