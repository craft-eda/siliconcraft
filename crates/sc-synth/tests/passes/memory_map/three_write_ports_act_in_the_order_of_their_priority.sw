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
  %7 = input "e2" : i1
  %8 = input "a2" : i2
  %9 = input "d2" : i1
  %10 = memory "m[0:3][0:0]" : !array<4 x i1>
  %11 = const 0x1 : i1
  write_port %10, %0, %2, %1, %3, %11 prio 0
  write_port %10, %0, %5, %4, %6, %11 prio 1
  write_port %10, %0, %8, %7, %9, %11 prio 5
  %12 = input "ra" : i2
  %13 = read_port %10, %12 : i1 anchor 0
  output "o" %13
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
# CHECK-NEXT:   %7 = input "e2" : i1
# CHECK-NEXT:   %8 = input "a2" : i2
# CHECK-NEXT:   %9 = input "d2" : i1
# CHECK-NEXT:   %10 = input "ra" : i2
# CHECK-NEXT:   output "o" %19
# CHECK-NEXT:   %11 = const 0x1 : i1
# CHECK-NEXT:   %12 = reg "m[0:3][0:0]" %0, %18 : !array<4 x i1>
# CHECK-NEXT:   %13 = array_inject %12, %2, %3 : !array<4 x i1>
# CHECK-NEXT:   %14 = mux %1, %13, %12 : !array<4 x i1>
# CHECK-NEXT:   %15 = array_inject %14, %5, %6 : !array<4 x i1>
# CHECK-NEXT:   %16 = mux %4, %15, %14 : !array<4 x i1>
# CHECK-NEXT:   %17 = array_inject %16, %8, %9 : !array<4 x i1>
# CHECK-NEXT:   %18 = mux %7, %17, %16 : !array<4 x i1>
# CHECK-NEXT:   %19 = array_get %12, %10 : i1 anchor 0
# CHECK-NEXT: }
