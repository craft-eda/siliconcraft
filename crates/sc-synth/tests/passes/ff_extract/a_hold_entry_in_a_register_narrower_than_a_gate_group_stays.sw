# RUN: word(ff_extract)
# MUTATE: ff_extract.onehot_narrow
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "a" : i2
  %2 = input "x" : i3
  %3 = input "y" : i3
  %4 = const 0x0 : i2
  %5 = const 0x1 : i2
  %6 = const 0x2 : i2
  %7 = icmp eq %1, %4 : i1
  %8 = icmp eq %1, %5 : i1
  %9 = icmp eq %1, %6 : i1
  %10 = or %7, %8, %9 : i1
  %11 = not %10 : i1
  %12 = concat %11, %9, %8, %7 : i4
  %13 = onehot_mux %12, %14, %2, %14, %3 : i3
  %14 = reg "q[2:0]" %0, %13 : i3
  output "q" %14
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "a" : i2
# CHECK-NEXT:   %2 = input "x" : i3
# CHECK-NEXT:   %3 = input "y" : i3
# CHECK-NEXT:   %4 = const 0x0 : i2
# CHECK-NEXT:   %5 = const 0x1 : i2
# CHECK-NEXT:   %6 = const 0x2 : i2
# CHECK-NEXT:   %7 = icmp eq %1, %4 : i1
# CHECK-NEXT:   %8 = icmp eq %1, %5 : i1
# CHECK-NEXT:   %9 = icmp eq %1, %6 : i1
# CHECK-NEXT:   %10 = or %7, %8, %9 : i1
# CHECK-NEXT:   %11 = not %10 : i1
# CHECK-NEXT:   %12 = concat %11, %9, %8, %7 : i4
# CHECK-NEXT:   %13 = onehot_mux %12, %14, %2, %14, %3 : i3
# CHECK-NEXT:   %14 = reg "q[2:0]" %0, %13 : i3
# CHECK-NEXT:   output "q" %14
# CHECK-NEXT: }
