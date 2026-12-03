# RUN: word(sroa)
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "i" : i1
  %2 = reg "p[0:1][1:0]" %0, %6 : !array<2 x i2>
  %3 = reg "q[0:1][1:0]" %0, %5 : !array<2 x i2>
  %4 = array_get %2, %1 : i2 anchor 0
  %5 = array_inject %2, %1, %4 : !array<2 x i2>
  %6 = array_inject %3, %1, %4 : !array<2 x i2>
  output "o" %4
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "i" : i1
# CHECK-NEXT:   output "o" %13
# CHECK-NEXT:   %2 = reg "p[0][1:0]" %0, %14 : i2
# CHECK-NEXT:   %3 = reg "p[1][1:0]" %0, %15 : i2
# CHECK-NEXT:   %4 = reg "q[0][1:0]" %0, %8 : i2
# CHECK-NEXT:   %5 = reg "q[1][1:0]" %0, %11 : i2
# CHECK-NEXT:   %6 = const 0x0 : i1
# CHECK-NEXT:   %7 = icmp eq %1, %6 : i1
# CHECK-NEXT:   %8 = mux %7, %2, %2 : i2
# CHECK-NEXT:   %9 = const 0x1 : i1
# CHECK-NEXT:   %10 = icmp eq %1, %9 : i1
# CHECK-NEXT:   %11 = mux %10, %3, %3 : i2
# CHECK-NEXT:   %12 = array_create %2, %3 : !array<2 x i2>
# CHECK-NEXT:   %13 = array_get %12, %1 : i2 anchor 0
# CHECK-NEXT:   %14 = mux %7, %13, %4 : i2
# CHECK-NEXT:   %15 = mux %10, %13, %5 : i2
# CHECK-NEXT: }
