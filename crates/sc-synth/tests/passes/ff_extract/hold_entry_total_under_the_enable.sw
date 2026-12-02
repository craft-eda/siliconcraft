# RUN: word(ff_extract)
# MUTATE: ff_extract.onehot_no_assumptions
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
  %12 = not %8 : i1
  %13 = and %11, %12 : i1
  %14 = concat %10, %6 : i2
  %15 = onehot_mux %14, %2, %16 : i4
  %16 = reg "q[3:0]" %0, %15 en %13 : i4
  output "q" %16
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
# CHECK-NEXT:   %12 = not %8 : i1
# CHECK-NEXT:   %13 = and %11, %12 : i1
# CHECK-NEXT:   %14 = reg "q[3:0]" %0, %2 en %16 : i4
# CHECK-NEXT:   output "q" %14
# CHECK-NEXT:   %15 = not %10 : i1
# CHECK-NEXT:   %16 = and %13, %15 : i1
# CHECK-NEXT: }
