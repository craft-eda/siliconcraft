# RUN: word(memory_map)
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "we" : i1
  %2 = input "a" : i1
  %3 = input "x" : i2
  %4 = input "y" : i2
  %5 = input "i" : i1
  %6 = array_create %3, %4 : !array<2 x i2>
  %7 = array_get %6, %5 : i2 anchor 1
  %8 = const 0x3 : i2
  %9 = memory "m[0:1][1:0]" : !array<2 x i2>
  write_port %9, %0, %2, %1, %7, %8 prio 0
  %10 = input "ra" : i1
  %11 = read_port %9, %10 : i2 anchor 0
  output "q" %11
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "we" : i1
# CHECK-NEXT:   %2 = input "a" : i1
# CHECK-NEXT:   %3 = input "x" : i2
# CHECK-NEXT:   %4 = input "y" : i2
# CHECK-NEXT:   %5 = input "i" : i1
# CHECK-NEXT:   %6 = input "ra" : i1
# CHECK-NEXT:   output "q" %13
# CHECK-NEXT:   %7 = array_create %3, %4 : !array<2 x i2>
# CHECK-NEXT:   %8 = array_get %7, %5 : i2 anchor 1
# CHECK-NEXT:   %9 = const 0x3 : i2
# CHECK-NEXT:   %10 = reg "m[0:1][1:0]" %0, %12 : !array<2 x i2>
# CHECK-NEXT:   %11 = array_inject %10, %2, %8 : !array<2 x i2>
# CHECK-NEXT:   %12 = mux %1, %11, %10 : !array<2 x i2>
# CHECK-NEXT:   %13 = array_get %10, %6 : i2 anchor 0
# CHECK-NEXT: }
