# RUN: word(ff_extract)
# MUTATE: ff_extract.onehot_flip_reset
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "a" : i2
  %2 = input "x" : i4
  %3 = const 0x0 : i2
  %4 = const 0x1 : i2
  %5 = icmp eq %1, %3 : i1
  %6 = icmp eq %1, %4 : i1
  %7 = or %5, %6 : i1
  %8 = not %7 : i1
  %9 = concat %8, %5 : i2
  %10 = onehot_mux %9, %2, %12 : i4
  %13 = const 0x5 : i4
  %11 = mux %6, %13, %10 : i4
  %12 = reg "q[3:0]" %0, %11 : i4
  output "q" %12
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "a" : i2
# CHECK-NEXT:   %2 = input "x" : i4
# CHECK-NEXT:   %3 = const 0x0 : i2
# CHECK-NEXT:   %4 = const 0x1 : i2
# CHECK-NEXT:   %5 = icmp eq %1, %3 : i1
# CHECK-NEXT:   %6 = icmp eq %1, %4 : i1
# CHECK-NEXT:   %7 = or %5, %6 : i1
# CHECK-NEXT:   %8 = not %7 : i1
# CHECK-NEXT:   %9 = const 0x5 : i4
# CHECK-NEXT:   %10 = reg "q[3:0]" %0, %2 en %11 rst sync %6, %9 : i4
# CHECK-NEXT:   output "q" %10
# CHECK-NEXT:   %11 = not %8 : i1
# CHECK-NEXT: }
