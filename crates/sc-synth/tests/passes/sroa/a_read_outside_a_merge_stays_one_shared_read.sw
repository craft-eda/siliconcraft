# RUN: word(sroa)
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "we" : i1
  %2 = input "a" : i2
  %3 = input "d" : i4
  %4 = reg "m[0:3][3:0]" %0, %7 en %1 : !array<4 x i4>
  %5 = array_get %4, %2 : i4 anchor 0
  %6 = add %5, %3 : i4
  %7 = array_inject %4, %2, %6 : !array<4 x i4>
  %8 = input "ra" : i2
  %9 = array_get %4, %8 : i4 anchor 1
  output "o" %9
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "we" : i1
# CHECK-NEXT:   %2 = input "a" : i2
# CHECK-NEXT:   %3 = input "d" : i4
# CHECK-NEXT:   %4 = input "ra" : i2
# CHECK-NEXT:   output "o" %24
# CHECK-NEXT:   %5 = array_create %8, %9, %10, %11 : !array<4 x i4>
# CHECK-NEXT:   %6 = array_get %5, %2 : i4 anchor 0
# CHECK-NEXT:   %7 = add %6, %3 : i4
# CHECK-NEXT:   %8 = reg "m[0][3:0]" %0, %14 en %1 : i4
# CHECK-NEXT:   %9 = reg "m[1][3:0]" %0, %17 en %1 : i4
# CHECK-NEXT:   %10 = reg "m[2][3:0]" %0, %20 en %1 : i4
# CHECK-NEXT:   %11 = reg "m[3][3:0]" %0, %23 en %1 : i4
# CHECK-NEXT:   %12 = const 0x0 : i2
# CHECK-NEXT:   %13 = icmp eq %2, %12 : i1
# CHECK-NEXT:   %14 = mux %13, %7, %8 : i4
# CHECK-NEXT:   %15 = const 0x1 : i2
# CHECK-NEXT:   %16 = icmp eq %2, %15 : i1
# CHECK-NEXT:   %17 = mux %16, %7, %9 : i4
# CHECK-NEXT:   %18 = const 0x2 : i2
# CHECK-NEXT:   %19 = icmp eq %2, %18 : i1
# CHECK-NEXT:   %20 = mux %19, %7, %10 : i4
# CHECK-NEXT:   %21 = const 0x3 : i2
# CHECK-NEXT:   %22 = icmp eq %2, %21 : i1
# CHECK-NEXT:   %23 = mux %22, %7, %11 : i4
# CHECK-NEXT:   %24 = array_get %5, %4 : i4 anchor 1
# CHECK-NEXT: }
