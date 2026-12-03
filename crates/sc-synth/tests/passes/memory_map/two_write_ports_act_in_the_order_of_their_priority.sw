# RUN: word(memory_map)
# MUTATE: memory_map.swap_priority
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "e0" : i1
  %2 = input "a0" : i2
  %3 = input "d0" : i1
  %4 = input "e1" : i1
  %5 = input "a1" : i2
  %6 = input "d1" : i1
  %7 = memory "m[0:3][0:0]" : !array<4 x i1>
  %8 = const 0x1 : i1
  write_port %7, %0, %2, %1, %3, %8 prio 0
  write_port %7, %0, %5, %4, %6, %8 prio 1
  %9 = input "ra" : i2
  %10 = read_port %7, %9 : i1 anchor 0
  output "o" %10
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "e0" : i1
# CHECK-NEXT:   %2 = input "a0" : i2
# CHECK-NEXT:   %3 = input "d0" : i1
# CHECK-NEXT:   %4 = input "e1" : i1
# CHECK-NEXT:   %5 = input "a1" : i2
# CHECK-NEXT:   %6 = input "d1" : i1
# CHECK-NEXT:   %7 = input "ra" : i2
# CHECK-NEXT:   output "o" %14
# CHECK-NEXT:   %8 = const 0x1 : i1
# CHECK-NEXT:   %9 = reg "m[0:3][0:0]" %0, %13 : !array<4 x i1>
# CHECK-NEXT:   %10 = array_inject %9, %2, %3 : !array<4 x i1>
# CHECK-NEXT:   %11 = mux %1, %10, %9 : !array<4 x i1>
# CHECK-NEXT:   %12 = array_inject %11, %5, %6 : !array<4 x i1>
# CHECK-NEXT:   %13 = mux %4, %12, %11 : !array<4 x i1>
# CHECK-NEXT:   %14 = array_get %9, %7 : i1 anchor 0
# CHECK-NEXT: }
