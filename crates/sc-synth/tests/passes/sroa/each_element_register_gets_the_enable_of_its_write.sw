# RUN: word(sroa,ff_extract)
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "we" : i1
  %2 = input "a" : i1
  %3 = input "d" : i2
  %4 = reg "m[0:1][1:0]" %0, %5 en %1 : !array<2 x i2>
  %5 = array_inject %4, %2, %3 : !array<2 x i2>
  %6 = input "ra" : i1
  %7 = array_get %4, %6 : i2 anchor 0
  output "o" %7
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "we" : i1
# CHECK-NEXT:   %2 = input "a" : i1
# CHECK-NEXT:   %3 = input "d" : i2
# CHECK-NEXT:   %4 = input "ra" : i1
# CHECK-NEXT:   output "o" %12
# CHECK-NEXT:   %5 = reg "m[0][1:0]" %0, %3 en %13 : i2
# CHECK-NEXT:   %6 = reg "m[1][1:0]" %0, %3 en %14 : i2
# CHECK-NEXT:   %7 = const 0x0 : i1
# CHECK-NEXT:   %8 = icmp eq %2, %7 : i1
# CHECK-NEXT:   %9 = const 0x1 : i1
# CHECK-NEXT:   %10 = icmp eq %2, %9 : i1
# CHECK-NEXT:   %11 = array_create %5, %6 : !array<2 x i2>
# CHECK-NEXT:   %12 = array_get %11, %4 : i2 anchor 0
# CHECK-NEXT:   %13 = and %1, %8 : i1
# CHECK-NEXT:   %14 = and %1, %10 : i1
# CHECK-NEXT: }
