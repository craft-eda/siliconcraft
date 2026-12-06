# RUN: word(ff_extract)
# MUTATE: ff_extract.onehot_total
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "a" : i2
  %2 = input "x" : i4
  %3 = input "c" : i1
  %4 = const 0x0 : i2
  %5 = const 0x1 : i2
  %6 = icmp eq %1, %4 : i1
  %7 = icmp eq %1, %5 : i1
  %8 = concat %7, %6 : i2
  %9 = mux %3, %2, %11 : i4
  %10 = onehot_mux %8, %11, %9 : i4
  %11 = reg "q[3:0]" %0, %10 : i4
  output "q" %11
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "a" : i2
# CHECK-NEXT:   %2 = input "x" : i4
# CHECK-NEXT:   %3 = input "c" : i1
# CHECK-NEXT:   %4 = const 0x0 : i2
# CHECK-NEXT:   %5 = const 0x1 : i2
# CHECK-NEXT:   %6 = icmp eq %1, %4 : i1
# CHECK-NEXT:   %7 = icmp eq %1, %5 : i1
# CHECK-NEXT:   %8 = concat %7, %6 : i2
# CHECK-NEXT:   %9 = mux %3, %2, %11 : i4
# CHECK-NEXT:   %10 = onehot_mux %8, %11, %9 : i4
# CHECK-NEXT:   %11 = reg "q[3:0]" %0, %10 : i4
# CHECK-NEXT:   output "q" %11
# CHECK-NEXT: }
