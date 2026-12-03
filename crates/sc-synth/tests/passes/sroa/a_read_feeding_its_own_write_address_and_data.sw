# RUN: word(sroa)
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "we" : i1
  %2 = input "a" : i2
  %3 = input "b" : i2
  %4 = reg "m[0:3][1:0]" %0, %7 en %1 : !array<4 x i2>
  %5 = array_get %4, %2 : i2 anchor 0
  %6 = array_get %4, %3 : i2 anchor 1
  %7 = array_inject %4, %6, %5 : !array<4 x i2>
  output "o" %5
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "we" : i1
# CHECK-NEXT:   %2 = input "a" : i2
# CHECK-NEXT:   %3 = input "b" : i2
# CHECK-NEXT:   output "o" %12
# CHECK-NEXT:   %4 = reg "m[0][1:0]" %0, %13 en %1 : i2
# CHECK-NEXT:   %5 = reg "m[1][1:0]" %0, %16 en %1 : i2
# CHECK-NEXT:   %6 = reg "m[2][1:0]" %0, %19 en %1 : i2
# CHECK-NEXT:   %7 = reg "m[3][1:0]" %0, %22 en %1 : i2
# CHECK-NEXT:   %8 = const 0x0 : i2
# CHECK-NEXT:   %9 = array_create %4, %5, %6, %7 : !array<4 x i2>
# CHECK-NEXT:   %10 = array_get %9, %3 : i2 anchor 1
# CHECK-NEXT:   %11 = icmp eq %10, %8 : i1
# CHECK-NEXT:   %12 = array_get %9, %2 : i2 anchor 0
# CHECK-NEXT:   %13 = mux %11, %12, %4 : i2
# CHECK-NEXT:   %14 = const 0x1 : i2
# CHECK-NEXT:   %15 = icmp eq %10, %14 : i1
# CHECK-NEXT:   %16 = mux %15, %12, %5 : i2
# CHECK-NEXT:   %17 = const 0x2 : i2
# CHECK-NEXT:   %18 = icmp eq %10, %17 : i1
# CHECK-NEXT:   %19 = mux %18, %12, %6 : i2
# CHECK-NEXT:   %20 = const 0x3 : i2
# CHECK-NEXT:   %21 = icmp eq %10, %20 : i1
# CHECK-NEXT:   %22 = mux %21, %12, %7 : i2
# CHECK-NEXT: }
