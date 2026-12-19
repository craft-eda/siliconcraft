# RUN: word(memory_share)
# MUTATE: memory_share.open_proof
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "a" : i2
  %2 = input "x" : i4
  %3 = input "d1" : i2
  %4 = input "d2" : i2
  %5 = const 0x3 : i2
  %6 = memory "m[0:3][1:0]" : !array<4 x i2>
  %7 = const 0x8 : i4
  %8 = const 0xc : i4
  %9 = icmp ult %2, %7 : i1
  %10 = icmp ult %2, %8 : i1
  write_port %6, %0, %1, %9, %3, %5 prio 0
  write_port %6, %0, %1, %10, %4, %5 prio 1
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "a" : i2
# CHECK-NEXT:   %2 = input "x" : i4
# CHECK-NEXT:   %3 = input "d1" : i2
# CHECK-NEXT:   %4 = input "d2" : i2
# CHECK-NEXT:   %5 = const 0x3 : i2
# CHECK-NEXT:   %6 = memory "m[0:3][1:0]" : !array<4 x i2>
# CHECK-NEXT:   %7 = const 0x8 : i4
# CHECK-NEXT:   %8 = const 0xc : i4
# CHECK-NEXT:   %9 = icmp ult %2, %7 : i1
# CHECK-NEXT:   %10 = icmp ult %2, %8 : i1
# CHECK-NEXT:   write_port %6, %0, %1, %9, %3, %5 prio 0
# CHECK-NEXT:   write_port %6, %0, %1, %10, %4, %5 prio 1
# CHECK-NEXT: }
