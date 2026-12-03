# RUN: word(memory_map)
# MUTATE: memory_map.merge_other_row
sc.word 1
dp_region #0 "p"
dp_region #1 "q"
module "top" {
  %0 = input "clk" : i1
  %1 = input "we" : i1
  %2 = undef : i1 #1
  %3 = input "d" : i2
  %4 = memory "m[0:1][1:0]" : !array<2 x i2> #0
  %5 = const 0x1 : i2
  write_port %4, %0, %2, %1, %3, %5 prio 0 #0
  %6 = input "ra" : i1
  %7 = read_port %4, %6 : i2 #0
  output "o" %7
}
# CHECK: sc.word 1
# CHECK-NEXT: dp_region #0 "p"
# CHECK-NEXT: dp_region #1 "q"
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "we" : i1
# CHECK-NEXT:   %2 = input "d" : i2
# CHECK-NEXT:   %3 = input "ra" : i1
# CHECK-NEXT:   output "o" %14
# CHECK-NEXT:   %4 = undef : i1 #1
# CHECK-NEXT:   %5 = const 0x1 : i2
# CHECK-NEXT:   %6 = reg "m[0:1][1:0]" %0, %13 : !array<2 x i2> #0
# CHECK-NEXT:   %7 = freeze %4 : i1 #1
# CHECK-NEXT:   %8 = array_get %6, %7 : i2 #0
# CHECK-NEXT:   %9 = extract %8, 1 : i1 #0
# CHECK-NEXT:   %10 = extract %2, 0 : i1 #0
# CHECK-NEXT:   %11 = concat %9, %10 : i2 #0
# CHECK-NEXT:   %12 = array_inject %6, %7, %11 : !array<2 x i2> #0
# CHECK-NEXT:   %13 = mux %1, %12, %6 : !array<2 x i2> #0
# CHECK-NEXT:   %14 = array_get %6, %3 : i2 #0
# CHECK-NEXT: }
