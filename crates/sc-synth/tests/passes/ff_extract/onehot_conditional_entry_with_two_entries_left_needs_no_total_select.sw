# RUN: word(ff_extract)
# MUTATE: ff_extract.onehot_rest_held
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "a" : i2
  %2 = input "x" : i4
  %3 = input "y" : i4
  %4 = input "c" : i1
  %5 = const 0x0 : i2
  %6 = const 0x1 : i2
  %7 = const 0x2 : i2
  %8 = icmp eq %1, %5 : i1
  %9 = icmp eq %1, %6 : i1
  %10 = icmp eq %1, %7 : i1
  %11 = concat %10, %9, %8 : i3
  %12 = mux %4, %2, %14 : i4
  %13 = onehot_mux %11, %14, %12, %3 : i4
  %14 = reg "q[3:0]" %0, %13 : i4
  output "q" %14
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "a" : i2
# CHECK-NEXT:   %2 = input "x" : i4
# CHECK-NEXT:   %3 = input "y" : i4
# CHECK-NEXT:   %4 = input "c" : i1
# CHECK-NEXT:   %5 = const 0x0 : i2
# CHECK-NEXT:   %6 = const 0x1 : i2
# CHECK-NEXT:   %7 = const 0x2 : i2
# CHECK-NEXT:   %8 = icmp eq %1, %5 : i1
# CHECK-NEXT:   %9 = icmp eq %1, %6 : i1
# CHECK-NEXT:   %10 = icmp eq %1, %7 : i1
# CHECK-NEXT:   %11 = reg "q[3:0]" %0, %16 en %17 : i4
# CHECK-NEXT:   output "q" %11
# CHECK-NEXT:   %12 = not %4 : i1
# CHECK-NEXT:   %13 = and %9, %12 : i1
# CHECK-NEXT:   %14 = or %13, %8 : i1
# CHECK-NEXT:   %15 = concat %10, %9 : i2
# CHECK-NEXT:   %16 = onehot_mux %15, %2, %3 : i4
# CHECK-NEXT:   %17 = not %14 : i1
# CHECK-NEXT: }
