# RUN: word(ff_extract)
# MUTATE: ff_extract.onehot_drop_hold_bit
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "a" : i2
  %2 = input "x" : i4
  %3 = const 0x0 : i2
  %4 = const 0x1 : i2
  %5 = const 0x2 : i2
  %6 = icmp eq %1, %3 : i1
  %7 = icmp eq %1, %4 : i1
  %8 = icmp eq %1, %5 : i1
  %9 = or %6, %7, %8 : i1
  %10 = not %9 : i1
  %11 = concat %10, %8, %7, %6 : i4
  %12 = onehot_mux %11, %13, %13, %13, %2 : i4
  %13 = reg "q[3:0]" %0, %12 : i4
  output "q" %13
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "a" : i2
# CHECK-NEXT:   %2 = input "x" : i4
# CHECK-NEXT:   %3 = const 0x0 : i2
# CHECK-NEXT:   %4 = const 0x1 : i2
# CHECK-NEXT:   %5 = const 0x2 : i2
# CHECK-NEXT:   %6 = icmp eq %1, %3 : i1
# CHECK-NEXT:   %7 = icmp eq %1, %4 : i1
# CHECK-NEXT:   %8 = icmp eq %1, %5 : i1
# CHECK-NEXT:   %9 = or %6, %7, %8 : i1
# CHECK-NEXT:   %10 = not %9 : i1
# CHECK-NEXT:   %11 = reg "q[3:0]" %0, %2 en %13 : i4
# CHECK-NEXT:   output "q" %11
# CHECK-NEXT:   %12 = or %8, %7, %6 : i1
# CHECK-NEXT:   %13 = not %12 : i1
# CHECK-NEXT: }
