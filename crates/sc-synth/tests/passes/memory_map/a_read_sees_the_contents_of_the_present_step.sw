# RUN: word(memory_map)
# MUTATE: memory_map.misroute_read
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "we" : i1
  %2 = input "a" : i1
  %3 = input "d" : i2
  %4 = memory "m[0:1][1:0]" : !array<2 x i2>
  %5 = const 0x3 : i2
  write_port %4, %0, %2, %1, %3, %5 prio 0
  %6 = read_port %4, %2 : i2 anchor 0
  %7 = read_port %4, %2 : i2 anchor 1
  output "o" %6
  output "p" %7
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "we" : i1
# CHECK-NEXT:   %2 = input "a" : i1
# CHECK-NEXT:   %3 = input "d" : i2
# CHECK-NEXT:   output "o" %8
# CHECK-NEXT:   output "p" %9
# CHECK-NEXT:   %4 = const 0x3 : i2
# CHECK-NEXT:   %5 = reg "m[0:1][1:0]" %0, %7 : !array<2 x i2>
# CHECK-NEXT:   %6 = array_inject %5, %2, %3 : !array<2 x i2>
# CHECK-NEXT:   %7 = mux %1, %6, %5 : !array<2 x i2>
# CHECK-NEXT:   %8 = array_get %5, %2 : i2 anchor 0
# CHECK-NEXT:   %9 = array_get %5, %2 : i2 anchor 1
# CHECK-NEXT: }
