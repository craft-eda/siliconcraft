# RUN: word(ff_extract)
# MUTATE: ff_extract.onehot_in_place
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "a" : i2
  %2 = input "x" : i4
  %3 = input "e" : i1
  %4 = const 0x0 : i2
  %5 = const 0x1 : i2
  %6 = icmp eq %1, %4 : i1
  %7 = icmp eq %1, %5 : i1
  %8 = or %6, %7 : i1
  %9 = not %8 : i1
  %10 = concat %9, %6 : i2
  %11 = onehot_mux %10, %2, %14 : i4
  %12 = mux %3, %14, %11 : i4
  %13 = mux %7, %14, %12 : i4
  %14 = reg "q[3:0]" %0, %13 : i4
  output "q" %14
  output "o" %12
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "a" : i2
# CHECK-NEXT:   %2 = input "x" : i4
# CHECK-NEXT:   %3 = input "e" : i1
# CHECK-NEXT:   %4 = const 0x0 : i2
# CHECK-NEXT:   %5 = const 0x1 : i2
# CHECK-NEXT:   %6 = icmp eq %1, %4 : i1
# CHECK-NEXT:   %7 = icmp eq %1, %5 : i1
# CHECK-NEXT:   %8 = or %6, %7 : i1
# CHECK-NEXT:   %9 = not %8 : i1
# CHECK-NEXT:   %10 = concat %9, %6 : i2
# CHECK-NEXT:   %11 = onehot_mux %10, %2, %13 : i4
# CHECK-NEXT:   %12 = mux %3, %13, %11 : i4
# CHECK-NEXT:   %13 = reg "q[3:0]" %0, %2 en %17 : i4
# CHECK-NEXT:   output "q" %13
# CHECK-NEXT:   output "o" %12
# CHECK-NEXT:   %14 = not %7 : i1
# CHECK-NEXT:   %15 = not %3 : i1
# CHECK-NEXT:   %16 = not %9 : i1
# CHECK-NEXT:   %17 = and %14, %15, %16 : i1
# CHECK-NEXT: }
