# RUN: word(memory_map)
# MUTATE: memory_map.drop_keep
# MUTATE: memory_map.drop_tag
# MUTATE: memory_map.drop_anchor
sc.word 1
dp_region #0 "p"
module "top" {
  %0 = input "clk" : i1
  %1 = input "we" : i1
  %2 = input "a" : i1
  %3 = input "d" : i2
  %4 = memory "m[0:1][1:0]" keep : !array<2 x i2> #0
  %5 = const 0x3 : i2
  write_port %4, %0, %2, %1, %3, %5 prio 0 #0
  %6 = input "ra" : i1
  %7 = read_port %4, %6 : i2 #0 anchor 0
  output "o" %7
}
# CHECK: sc.word 1
# CHECK-NEXT: dp_region #0 "p"
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "we" : i1
# CHECK-NEXT:   %2 = input "a" : i1
# CHECK-NEXT:   %3 = input "d" : i2
# CHECK-NEXT:   %4 = input "ra" : i1
# CHECK-NEXT:   output "o" %9
# CHECK-NEXT:   %5 = const 0x3 : i2
# CHECK-NEXT:   %6 = reg "m[0:1][1:0]" %0, %8 keep : !array<2 x i2> #0
# CHECK-NEXT:   %7 = array_inject %6, %2, %3 : !array<2 x i2> #0
# CHECK-NEXT:   %8 = mux %1, %7, %6 : !array<2 x i2> #0
# CHECK-NEXT:   %9 = array_get %6, %4 : i2 #0 anchor 0
# CHECK-NEXT: }
