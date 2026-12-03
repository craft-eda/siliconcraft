# RUN: word(memory_map)
# MUTATE: memory_map.mask_invert
# MUTATE: memory_map.merge_other_row
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "we" : i1
  %2 = input "a" : i1
  %3 = input "d" : i3
  %4 = input "k" : i3
  %5 = memory "m[0:1][2:0]" : !array<2 x i3>
  write_port %5, %0, %2, %1, %3, %4 prio 0
  %6 = input "ra" : i1
  %7 = read_port %5, %6 : i3 anchor 0
  output "o" %7
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "we" : i1
# CHECK-NEXT:   %2 = input "a" : i1
# CHECK-NEXT:   %3 = input "d" : i3
# CHECK-NEXT:   %4 = input "k" : i3
# CHECK-NEXT:   %5 = input "ra" : i1
# CHECK-NEXT:   output "o" %14
# CHECK-NEXT:   %6 = reg "m[0:1][2:0]" %0, %13 : !array<2 x i3>
# CHECK-NEXT:   %7 = array_get %6, %2 : i3
# CHECK-NEXT:   %8 = and %3, %4 : i3
# CHECK-NEXT:   %9 = not %4 : i3
# CHECK-NEXT:   %10 = and %7, %9 : i3
# CHECK-NEXT:   %11 = or %8, %10 : i3
# CHECK-NEXT:   %12 = array_inject %6, %2, %11 : !array<2 x i3>
# CHECK-NEXT:   %13 = mux %1, %12, %6 : !array<2 x i3>
# CHECK-NEXT:   %14 = array_get %6, %5 : i3 anchor 0
# CHECK-NEXT: }
