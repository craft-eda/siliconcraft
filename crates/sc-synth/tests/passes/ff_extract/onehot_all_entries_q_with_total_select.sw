# RUN: word(ff_extract)
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "a" : i2
  %2 = const 0x0 : i2
  %3 = const 0x1 : i2
  %4 = const 0x2 : i2
  %5 = icmp eq %1, %2 : i1
  %6 = icmp eq %1, %3 : i1
  %7 = icmp eq %1, %4 : i1
  %8 = or %5, %6, %7 : i1
  %9 = not %8 : i1
  %10 = concat %9, %7, %6, %5 : i4
  %11 = onehot_mux %10, %12, %12, %12, %12 : i4
  %12 = reg "q[3:0]" %0, %11 : i4
  output "q" %12
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "a" : i2
# CHECK-NEXT:   %2 = const 0x0 : i2
# CHECK-NEXT:   %3 = const 0x1 : i2
# CHECK-NEXT:   %4 = const 0x2 : i2
# CHECK-NEXT:   %5 = icmp eq %1, %2 : i1
# CHECK-NEXT:   %6 = icmp eq %1, %3 : i1
# CHECK-NEXT:   %7 = icmp eq %1, %4 : i1
# CHECK-NEXT:   %8 = or %5, %6, %7 : i1
# CHECK-NEXT:   %9 = not %8 : i1
# CHECK-NEXT:   %10 = reg "q[3:0]" %0, %12 : i4
# CHECK-NEXT:   output "q" %10
# CHECK-NEXT:   %11 = or %7, %6, %5 : i1
# CHECK-NEXT:   %12 = mux %11, %10, %10 : i4
# CHECK-NEXT: }
