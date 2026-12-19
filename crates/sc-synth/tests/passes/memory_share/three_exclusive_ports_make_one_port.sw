# RUN: word(memory_share)
# MUTATE: memory_share.swap_arms
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "a" : i2
  %2 = input "s" : i1
  %3 = input "t" : i1
  %4 = input "d1" : i2
  %5 = input "d2" : i2
  %6 = input "d3" : i2
  %7 = const 0x3 : i2
  %8 = memory "m[0:3][1:0]" : !array<4 x i2>
  %9 = not %2 : i1
  %10 = not %3 : i1
  %11 = and %9, %3 : i1
  %12 = and %9, %10 : i1
  write_port %8, %0, %1, %2, %4, %7 prio 0
  write_port %8, %0, %1, %11, %5, %7 prio 1
  write_port %8, %0, %1, %12, %6, %7 prio 2
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "a" : i2
# CHECK-NEXT:   %2 = input "s" : i1
# CHECK-NEXT:   %3 = input "t" : i1
# CHECK-NEXT:   %4 = input "d1" : i2
# CHECK-NEXT:   %5 = input "d2" : i2
# CHECK-NEXT:   %6 = input "d3" : i2
# CHECK-NEXT:   %7 = const 0x3 : i2
# CHECK-NEXT:   %8 = memory "m[0:3][1:0]" : !array<4 x i2>
# CHECK-NEXT:   %9 = not %2 : i1
# CHECK-NEXT:   %10 = not %3 : i1
# CHECK-NEXT:   %11 = and %9, %3 : i1
# CHECK-NEXT:   %12 = and %9, %10 : i1
# CHECK-NEXT:   %13 = or %2, %11, %12 : i1
# CHECK-NEXT:   %14 = mux %11, %5, %4 : i2
# CHECK-NEXT:   %15 = mux %12, %6, %14 : i2
# CHECK-NEXT:   write_port %8, %0, %1, %13, %15, %7 prio 2
# CHECK-NEXT: }
