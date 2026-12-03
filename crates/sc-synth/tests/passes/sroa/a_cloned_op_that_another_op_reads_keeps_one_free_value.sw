# RUN: word(sroa)
# MUTATE: sroa.copy_survivor
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "a" : i1
  %2 = undef : i2 anchor 0
  %3 = reg "m[0:1][1:0]" %0, %6 : !array<2 x i2>
  %4 = array_get %3, %1 : i2 anchor 1
  %5 = or %4, %2 : i2
  %6 = array_inject %3, %1, %5 : !array<2 x i2>
  output "o" %5
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "a" : i1
# CHECK-NEXT:   output "o" %5
# CHECK-NEXT:   %2 = undef : i2 anchor 0
# CHECK-NEXT:   %3 = array_create %6, %7 : !array<2 x i2>
# CHECK-NEXT:   %4 = array_get %3, %1 : i2 anchor 1
# CHECK-NEXT:   %5 = or %4, %8 : i2
# CHECK-NEXT:   %6 = reg "m[0][1:0]" %0, %12 : i2
# CHECK-NEXT:   %7 = reg "m[1][1:0]" %0, %16 : i2
# CHECK-NEXT:   %8 = freeze %2 : i2
# CHECK-NEXT:   %9 = or %6, %8 : i2
# CHECK-NEXT:   %10 = const 0x0 : i1
# CHECK-NEXT:   %11 = icmp eq %1, %10 : i1
# CHECK-NEXT:   %12 = mux %11, %9, %6 : i2
# CHECK-NEXT:   %13 = or %7, %8 : i2
# CHECK-NEXT:   %14 = const 0x1 : i1
# CHECK-NEXT:   %15 = icmp eq %1, %14 : i1
# CHECK-NEXT:   %16 = mux %15, %13, %7 : i2
# CHECK-NEXT: }
