# RUN: word(memory_map)
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "we" : i1
  %2 = input "a" : i1
  %3 = input "d" : i2
  %4 = reg "z[1:0]" %0, %3 : i2
  %5 = memory "m[0:1][1:0]" : !array<2 x i2>
  %6 = const 0x3 : i2
  write_port %5, %0, %2, %1, %3, %6 prio 0
  %7 = read_port %5, %2 : i2 anchor 0
  output "o" %7
  output "p" %4
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "we" : i1
# CHECK-NEXT:   %2 = input "a" : i1
# CHECK-NEXT:   %3 = input "d" : i2
# CHECK-NEXT:   output "o" %9
# CHECK-NEXT:   output "p" %4
# CHECK-NEXT:   %4 = reg "z[1:0]" %0, %3 : i2
# CHECK-NEXT:   %5 = const 0x3 : i2
# CHECK-NEXT:   %6 = reg "m[0:1][1:0]" %0, %8 : !array<2 x i2>
# CHECK-NEXT:   %7 = array_inject %6, %2, %3 : !array<2 x i2>
# CHECK-NEXT:   %8 = mux %1, %7, %6 : !array<2 x i2>
# CHECK-NEXT:   %9 = array_get %6, %2 : i2 anchor 0
# CHECK-NEXT: }
