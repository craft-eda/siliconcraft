/* Start of the programs: the vector table, the stack, `main`, and the end of the run. A return
   from `main` stores its value (0 is a pass) to the halt address of `tb.sv`. A trap that is not
   an `ecall` stores 0xdead0000 plus its cause; an `ecall` stores `a0`. */
        .equ HALT_ADDR, 0x00020000

        .section .vectors, "ax"
        .option push
        .option norvc
        .global _vectors
_vectors:
        .rept 32
        j trap
        .endr
        .option pop

        .section .text.start, "ax"
        .global _start
_start:
        la sp, _stack_top
        la t0, _vectors
        csrw mtvec, t0
        call main
        j exit

        .global exit
exit:
        li t0, HALT_ADDR
        sw a0, 0(t0)
1:      j 1b

trap:
        csrr t0, mcause
        li t1, 11
        beq t0, t1, exit
        li t1, 0xdead0000
        or a0, t1, t0
        j exit
