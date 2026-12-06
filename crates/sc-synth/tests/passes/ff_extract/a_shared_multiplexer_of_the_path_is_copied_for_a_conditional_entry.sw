# RUN: word(ff_extract)
# MUTATE: ff_extract.onehot_in_place
# MUTATE: ff_extract.onehot_rest_held
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "a" : i2
  %2 = input "x" : i4
  %3 = input "c" : i1
  %4 = input "e" : i1
  %5 = const 0x0 : i2
  %7 = icmp eq %1, %5 : i1
  %10 = not %7 : i1
  %11 = concat %10, %7 : i2
  %12 = mux %3, %2, %15 : i4
  %13 = onehot_mux %11, %15, %12 : i4
  %14 = mux %4, %15, %13 : i4
  %15 = reg "q[3:0]" %0, %14 : i4
  output "q" %15
  output "o" %14
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "a" : i2
# CHECK-NEXT:   %2 = input "x" : i4
# CHECK-NEXT:   %3 = input "c" : i1
# CHECK-NEXT:   %4 = input "e" : i1
# CHECK-NEXT:   %5 = const 0x0 : i2
# CHECK-NEXT:   %6 = icmp eq %1, %5 : i1
# CHECK-NEXT:   %7 = not %6 : i1
# CHECK-NEXT:   %8 = concat %7, %6 : i2
# CHECK-NEXT:   %9 = mux %3, %2, %12 : i4
# CHECK-NEXT:   %10 = onehot_mux %8, %12, %9 : i4
# CHECK-NEXT:   %11 = mux %4, %12, %10 : i4
# CHECK-NEXT:   %12 = reg "q[3:0]" %0, %2 en %18 : i4
# CHECK-NEXT:   output "q" %12
# CHECK-NEXT:   output "o" %11
# CHECK-NEXT:   %13 = not %3 : i1
# CHECK-NEXT:   %14 = and %7, %13 : i1
# CHECK-NEXT:   %15 = or %14, %6 : i1
# CHECK-NEXT:   %16 = not %4 : i1
# CHECK-NEXT:   %17 = not %15 : i1
# CHECK-NEXT:   %18 = and %16, %17 : i1
# CHECK-NEXT: }
