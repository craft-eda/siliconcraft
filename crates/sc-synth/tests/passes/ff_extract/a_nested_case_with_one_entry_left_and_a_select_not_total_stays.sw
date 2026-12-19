# RUN: word(ff_extract)
# MUTATE: ff_extract.onehot_total
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "s" : i1
  %2 = input "i" : i2
  %3 = input "r" : i1
  %4 = input "y" : i4
  %5 = input "z" : i4
  %6 = const 0x0 : i2
  %7 = const 0x1 : i2
  %8 = icmp eq %2, %6 : i1
  %9 = icmp eq %2, %7 : i1
  %10 = concat %9, %8 : i2
  %11 = mux %3, %4, %14 : i4
  %12 = onehot_mux %10, %11, %14 : i4
  %13 = mux %1, %12, %5 : i4
  %14 = reg "q[3:0]" %0, %13 : i4
  output "q" %14
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "s" : i1
# CHECK-NEXT:   %2 = input "i" : i2
# CHECK-NEXT:   %3 = input "r" : i1
# CHECK-NEXT:   %4 = input "y" : i4
# CHECK-NEXT:   %5 = input "z" : i4
# CHECK-NEXT:   %6 = const 0x0 : i2
# CHECK-NEXT:   %7 = const 0x1 : i2
# CHECK-NEXT:   %8 = icmp eq %2, %6 : i1
# CHECK-NEXT:   %9 = icmp eq %2, %7 : i1
# CHECK-NEXT:   %10 = concat %9, %8 : i2
# CHECK-NEXT:   %11 = mux %3, %4, %14 : i4
# CHECK-NEXT:   %12 = onehot_mux %10, %11, %14 : i4
# CHECK-NEXT:   %13 = mux %1, %12, %5 : i4
# CHECK-NEXT:   %14 = reg "q[3:0]" %0, %13 : i4
# CHECK-NEXT:   output "q" %14
# CHECK-NEXT: }
