# RUN: word(sroa)
# MUTATE: sroa.misplaced_copy
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "d" : i2
  %2 = input "ra" : i1
  %3 = undef : i1 anchor 0
  %4 = reg "m[0:1][1:0]" %0, %5 : !array<2 x i2>
  %5 = array_inject %4, %3, %1 : !array<2 x i2>
  %6 = array_get %4, %2 : i2 anchor 1
  output "o" %6
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "d" : i2
# CHECK-NEXT:   %2 = input "ra" : i1
# CHECK-NEXT:   output "o" %14
# CHECK-NEXT:   %3 = undef : i1 anchor 0
# CHECK-NEXT:   %4 = reg "m[0][1:0]" %0, %9 : i2
# CHECK-NEXT:   %5 = reg "m[1][1:0]" %0, %12 : i2
# CHECK-NEXT:   %6 = const 0x0 : i1
# CHECK-NEXT:   %7 = freeze %3 : i1
# CHECK-NEXT:   %8 = icmp eq %7, %6 : i1
# CHECK-NEXT:   %9 = mux %8, %1, %4 : i2
# CHECK-NEXT:   %10 = const 0x1 : i1
# CHECK-NEXT:   %11 = icmp eq %7, %10 : i1
# CHECK-NEXT:   %12 = mux %11, %1, %5 : i2
# CHECK-NEXT:   %13 = array_create %4, %5 : !array<2 x i2>
# CHECK-NEXT:   %14 = array_get %13, %2 : i2 anchor 1
# CHECK-NEXT: }
