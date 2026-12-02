# RUN: word(ff_extract)
# MUTATE: ff_extract.onehot_total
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
  %11 = not %7 : i1
  %12 = concat %10, %6 : i2
  %13 = onehot_mux %12, %2, %14 : i4
  %14 = reg "q[3:0]" %0, %13 en %11 : i4
  output "q" %14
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
# CHECK-NEXT:   %11 = not %7 : i1
# CHECK-NEXT:   %12 = concat %10, %6 : i2
# CHECK-NEXT:   %13 = onehot_mux %12, %2, %14 : i4
# CHECK-NEXT:   %14 = reg "q[3:0]" %0, %13 en %11 : i4
# CHECK-NEXT:   output "q" %14
# CHECK-NEXT: }
