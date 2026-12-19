# RUN: word(ff_extract)
# MUTATE: ff_extract.onehot_flip_hold
sc.word 1
module "vhdl_fsm" {
  %0 = input "clk" : i1
  %1 = const 0x0 : i4
  %2 = const 0x1 : i4
  %3 = const 0x2 : i4
  %4 = icmp eq %11, %1 : i1
  %5 = icmp eq %11, %3 : i1
  %6 = or %4, %5 : i1
  %7 = not %6 : i1
  %8 = concat %7, %4 : i2
  %9 = onehot_mux %8, %2, %11 : i4
  %10 = mux %5, %11, %9 : i4
  %11 = reg "state[3:0]" %0, %10 : i4
  output "state" %11
}
# CHECK: sc.word 1
# CHECK-NEXT: module "vhdl_fsm" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = const 0x0 : i4
# CHECK-NEXT:   %2 = const 0x1 : i4
# CHECK-NEXT:   %3 = const 0x2 : i4
# CHECK-NEXT:   %4 = icmp eq %8, %1 : i1
# CHECK-NEXT:   %5 = icmp eq %8, %3 : i1
# CHECK-NEXT:   %6 = or %4, %5 : i1
# CHECK-NEXT:   %7 = not %6 : i1
# CHECK-NEXT:   %8 = reg "state[3:0]" %0, %2 en %11 : i4
# CHECK-NEXT:   output "state" %8
# CHECK-NEXT:   %9 = not %5 : i1
# CHECK-NEXT:   %10 = not %7 : i1
# CHECK-NEXT:   %11 = and %9, %10 : i1
# CHECK-NEXT: }
