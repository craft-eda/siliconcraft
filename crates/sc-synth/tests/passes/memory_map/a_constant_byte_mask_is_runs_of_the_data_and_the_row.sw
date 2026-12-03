# RUN: word(memory_map)
# MUTATE: memory_map.mask_invert
# MUTATE: memory_map.merge_other_row
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "we" : i1
  %2 = input "a" : i1
  %3 = input "d" : i4
  %4 = memory "m[0:1][3:0]" : !array<2 x i4>
  %5 = const 0xc : i4
  write_port %4, %0, %2, %1, %3, %5 prio 0
  %6 = input "ra" : i1
  %7 = read_port %4, %6 : i4 anchor 0
  output "o" %7
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "we" : i1
# CHECK-NEXT:   %2 = input "a" : i1
# CHECK-NEXT:   %3 = input "d" : i4
# CHECK-NEXT:   %4 = input "ra" : i1
# CHECK-NEXT:   output "o" %13
# CHECK-NEXT:   %5 = const 0xc : i4
# CHECK-NEXT:   %6 = reg "m[0:1][3:0]" %0, %12 : !array<2 x i4>
# CHECK-NEXT:   %7 = array_get %6, %2 : i4
# CHECK-NEXT:   %8 = extract %3, 2 : i2
# CHECK-NEXT:   %9 = extract %7, 0 : i2
# CHECK-NEXT:   %10 = concat %8, %9 : i4
# CHECK-NEXT:   %11 = array_inject %6, %2, %10 : !array<2 x i4>
# CHECK-NEXT:   %12 = mux %1, %11, %6 : !array<2 x i4>
# CHECK-NEXT:   %13 = array_get %6, %4 : i4 anchor 0
# CHECK-NEXT: }
