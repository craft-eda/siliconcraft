# RUN: word(memory_share)
# MUTATE: memory_share.lane_data
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "a" : i2
  %2 = input "e1" : i1
  %3 = input "e2" : i1
  %4 = input "d1" : i2
  %5 = input "d2" : i2
  %6 = memory "m[0:3][1:0]" : !array<4 x i2>
  %7 = const 0x3 : i2
  %8 = const 0x2 : i2
  write_port %6, %0, %1, %2, %4, %7 prio 0
  write_port %6, %0, %1, %2, %5, %8 prio 1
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
# CHECK-NEXT:   %7 = const 0x3 : i2
# CHECK-NEXT:   %8 = const 0x2 : i2
# CHECK-NEXT:   %9 = const 0x3 : i2
# CHECK-NEXT:   %10 = extract %5, 1 : i1
# CHECK-NEXT:   %11 = extract %4, 0 : i1
# CHECK-NEXT:   %12 = concat %10, %11 : i2
# CHECK-NEXT:   write_port %6, %0, %1, %2, %12, %9 prio 1
# CHECK-NEXT: }
