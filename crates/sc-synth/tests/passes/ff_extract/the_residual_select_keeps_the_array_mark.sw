# RUN: word(ff_extract)
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "a" : i2
  %2 = input "x" : i4
  %3 = input "y" : i4
  %4 = input "z" : i4
  %5 = const 0x0 : i2
  %6 = const 0x1 : i2
  %7 = const 0x2 : i2
  %8 = const 0x3 : i2
  %9 = icmp eq %1, %5 : i1
  %10 = icmp eq %1, %6 : i1
  %11 = icmp eq %1, %7 : i1
  %12 = icmp eq %1, %8 : i1
  %13 = concat %12, %11, %10, %9 : i4
  %14 = onehot_mux array %13, %2, %15, %3, %4 : i4
  %15 = reg "q[3:0]" %0, %14 : i4
  output "q" %15
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "a" : i2
# CHECK-NEXT:   %2 = input "x" : i4
# CHECK-NEXT:   %3 = input "y" : i4
# CHECK-NEXT:   %4 = input "z" : i4
# CHECK-NEXT:   %5 = const 0x0 : i2
# CHECK-NEXT:   %6 = const 0x1 : i2
# CHECK-NEXT:   %7 = const 0x2 : i2
# CHECK-NEXT:   %8 = const 0x3 : i2
# CHECK-NEXT:   %9 = icmp eq %1, %5 : i1
# CHECK-NEXT:   %10 = icmp eq %1, %6 : i1
# CHECK-NEXT:   %11 = icmp eq %1, %7 : i1
# CHECK-NEXT:   %12 = icmp eq %1, %8 : i1
# CHECK-NEXT:   %13 = reg "q[3:0]" %0, %16 en %17 : i4
# CHECK-NEXT:   output "q" %13
# CHECK-NEXT:   %14 = or %12, %10 : i1
# CHECK-NEXT:   %15 = concat %14, %11, %9 : i3
# CHECK-NEXT:   %16 = onehot_mux array %15, %2, %3, %4 : i4
# CHECK-NEXT:   %17 = not %10 : i1
# CHECK-NEXT: }
