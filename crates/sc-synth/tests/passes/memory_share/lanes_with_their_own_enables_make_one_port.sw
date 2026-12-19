# RUN: word(memory_share)
# MUTATE: memory_share.lane_mask
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "a" : i2
  %2 = input "e1" : i1
  %3 = input "e2" : i1
  %4 = input "d1" : i2
  %5 = input "d2" : i2
  %6 = memory "m[0:3][1:0]" : !array<4 x i2>
  %7 = const 0x1 : i2
  %8 = const 0x2 : i2
  write_port %6, %0, %1, %2, %4, %7 prio 0
  write_port %6, %0, %1, %3, %5, %8 prio 1
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "a" : i2
# CHECK-NEXT:   %2 = input "e1" : i1
# CHECK-NEXT:   %3 = input "e2" : i1
# CHECK-NEXT:   %4 = input "d1" : i2
# CHECK-NEXT:   %5 = input "d2" : i2
# CHECK-NEXT:   %6 = memory "m[0:3][1:0]" : !array<4 x i2>
# CHECK-NEXT:   %7 = const 0x1 : i2
# CHECK-NEXT:   %8 = const 0x2 : i2
# CHECK-NEXT:   %9 = or %2, %3 : i1
# CHECK-NEXT:   %10 = const 0x0 : i2
# CHECK-NEXT:   %11 = const 0x1 : i2
# CHECK-NEXT:   %12 = mux %2, %11, %10 : i2
# CHECK-NEXT:   %13 = const 0x2 : i2
# CHECK-NEXT:   %14 = mux %3, %13, %10 : i2
# CHECK-NEXT:   %15 = or %12, %14 : i2
# CHECK-NEXT:   %16 = extract %5, 1 : i1
# CHECK-NEXT:   %17 = extract %4, 0 : i1
# CHECK-NEXT:   %18 = concat %16, %17 : i2
# CHECK-NEXT:   write_port %6, %0, %1, %9, %18, %15 prio 1
# CHECK-NEXT: }
