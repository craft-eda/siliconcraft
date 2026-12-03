# RUN: word(sroa)
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "d" : i1
  %2 = input "a" : i1
  %3 = input "w" : i2
  %4 = reg "p[0:1][0:0]" %0, %8 : !array<2 x i1>
  %5 = reg "m[0:1][1:0]" %0, %9 : !array<2 x i2>
  %6 = const 0x0 : i1
  %7 = array_get %4, %6 : i1 anchor 0
  %8 = array_inject %4, %2, %1 : !array<2 x i1>
  %9 = array_inject %5, %7, %3 : !array<2 x i2>
  %10 = array_get %5, %7 : i2 anchor 1
  output "o" %10
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "d" : i1
# CHECK-NEXT:   %2 = input "a" : i1
# CHECK-NEXT:   %3 = input "w" : i2
# CHECK-NEXT:   output "o" %22
# CHECK-NEXT:   %4 = const 0x0 : i1
# CHECK-NEXT:   %5 = reg "p[0][0]" %0, %9 : i1
# CHECK-NEXT:   %6 = reg "p[1][0]" %0, %12 : i1
# CHECK-NEXT:   %7 = const 0x0 : i1
# CHECK-NEXT:   %8 = icmp eq %2, %7 : i1
# CHECK-NEXT:   %9 = mux %8, %1, %5 : i1
# CHECK-NEXT:   %10 = const 0x1 : i1
# CHECK-NEXT:   %11 = icmp eq %2, %10 : i1
# CHECK-NEXT:   %12 = mux %11, %1, %6 : i1
# CHECK-NEXT:   %13 = reg "m[0][1:0]" %0, %17 : i2
# CHECK-NEXT:   %14 = reg "m[1][1:0]" %0, %20 : i2
# CHECK-NEXT:   %15 = const 0x0 : i1
# CHECK-NEXT:   %16 = icmp eq %5, %15 : i1
# CHECK-NEXT:   %17 = mux %16, %3, %13 : i2
# CHECK-NEXT:   %18 = const 0x1 : i1
# CHECK-NEXT:   %19 = icmp eq %5, %18 : i1
# CHECK-NEXT:   %20 = mux %19, %3, %14 : i2
# CHECK-NEXT:   %21 = array_create %13, %14 : !array<2 x i2>
# CHECK-NEXT:   %22 = array_get %21, %5 : i2 anchor 1
# CHECK-NEXT: }
