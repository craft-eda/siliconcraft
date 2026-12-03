# RUN: word(ff_extract)
# MUTATE: ff_extract.onehot_drop_hold_bit
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "a" : i2
  %2 = input "x" : i4
  %3 = input "y" : i4
  %4 = const 0x0 : i2
  %5 = const 0x1 : i2
  %6 = const 0x2 : i2
  %7 = icmp eq %1, %4 : i1
  %8 = icmp eq %1, %5 : i1
  %9 = icmp eq %1, %6 : i1
  %10 = or %7, %8, %9 : i1
  %11 = not %10 : i1
  %12 = concat %11, %9, %8, %7 : i4
  %13 = onehot_mux %12, %14, %2, %14, %3 : i4
  %14 = reg "q[3:0]" %0, %13 : i4
  output "q" %14
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "a" : i2
# CHECK-NEXT:   %2 = input "x" : i4
# CHECK-NEXT:   %3 = input "y" : i4
# CHECK-NEXT:   %4 = const 0x0 : i2
# CHECK-NEXT:   %5 = const 0x1 : i2
# CHECK-NEXT:   %6 = const 0x2 : i2
# CHECK-NEXT:   %7 = icmp eq %1, %4 : i1
# CHECK-NEXT:   %8 = icmp eq %1, %5 : i1
# CHECK-NEXT:   %9 = icmp eq %1, %6 : i1
# CHECK-NEXT:   %10 = or %7, %8, %9 : i1
# CHECK-NEXT:   %11 = not %10 : i1
# CHECK-NEXT:   %12 = reg "q[3:0]" %0, %16 en %17 : i4
# CHECK-NEXT:   output "q" %12
# CHECK-NEXT:   %13 = or %9, %7 : i1
# CHECK-NEXT:   %14 = or %8, %13 : i1
# CHECK-NEXT:   %15 = concat %11, %14 : i2
# CHECK-NEXT:   %16 = onehot_mux %15, %2, %3 : i4
# CHECK-NEXT:   %17 = not %13 : i1
# CHECK-NEXT: }
