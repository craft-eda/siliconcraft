# RUN: word(memory_map)
# MUTATE: memory_map.swap_priority
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "we1" : i1
  %2 = input "we2" : i1
  %3 = input "a" : i2
  %4 = input "d1" : i2
  %5 = input "d2" : i2
  %6 = memory "mem[0:3][1:0]" : !array<4 x i2>
  %7 = const 0x3 : i2
  write_port %6, %0, %3, %1, %4, %7 prio 0
  write_port %6, %0, %3, %2, %5, %7 prio 1
  %8 = input "ra" : i2
  %9 = read_port %6, %8 : i2 anchor 0
  output "q" %9
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "we1" : i1
# CHECK-NEXT:   %2 = input "we2" : i1
# CHECK-NEXT:   %3 = input "a" : i2
# CHECK-NEXT:   %4 = input "d1" : i2
# CHECK-NEXT:   %5 = input "d2" : i2
# CHECK-NEXT:   %6 = input "ra" : i2
# CHECK-NEXT:   output "q" %13
# CHECK-NEXT:   %7 = const 0x3 : i2
# CHECK-NEXT:   %8 = reg "mem[0:3][1:0]" %0, %12 : !array<4 x i2>
# CHECK-NEXT:   %9 = array_inject %8, %3, %4 : !array<4 x i2>
# CHECK-NEXT:   %10 = mux %1, %9, %8 : !array<4 x i2>
# CHECK-NEXT:   %11 = array_inject %10, %3, %5 : !array<4 x i2>
# CHECK-NEXT:   %12 = mux %2, %11, %10 : !array<4 x i2>
# CHECK-NEXT:   %13 = array_get %8, %6 : i2 anchor 0
# CHECK-NEXT: }
