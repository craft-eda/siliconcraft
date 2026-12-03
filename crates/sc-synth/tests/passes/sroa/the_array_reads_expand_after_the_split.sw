# RUN: word(sroa,expand_array_get)
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "we" : i1
  %2 = input "a" : i2
  %3 = input "d" : i2
  %4 = reg "m[0:3][1:0]" %0, %6 en %1 : !array<4 x i2>
  %5 = input "ra" : i2
  %6 = array_inject %4, %2, %3 : !array<4 x i2>
  %7 = array_get %4, %5 : i2 anchor 0
  output "o" %7
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "we" : i1
# CHECK-NEXT:   %2 = input "a" : i2
# CHECK-NEXT:   %3 = input "d" : i2
# CHECK-NEXT:   %4 = input "ra" : i2
# CHECK-NEXT:   output "o" %25
# CHECK-NEXT:   %5 = reg "m[0][1:0]" %0, %11 en %1 : i2
# CHECK-NEXT:   %6 = reg "m[1][1:0]" %0, %14 en %1 : i2
# CHECK-NEXT:   %7 = reg "m[2][1:0]" %0, %17 en %1 : i2
# CHECK-NEXT:   %8 = reg "m[3][1:0]" %0, %20 en %1 : i2
# CHECK-NEXT:   %9 = const 0x0 : i2
# CHECK-NEXT:   %10 = icmp eq %2, %9 : i1
# CHECK-NEXT:   %11 = mux %10, %3, %5 : i2
# CHECK-NEXT:   %12 = const 0x1 : i2
# CHECK-NEXT:   %13 = icmp eq %2, %12 : i1
# CHECK-NEXT:   %14 = mux %13, %3, %6 : i2
# CHECK-NEXT:   %15 = const 0x2 : i2
# CHECK-NEXT:   %16 = icmp eq %2, %15 : i1
# CHECK-NEXT:   %17 = mux %16, %3, %7 : i2
# CHECK-NEXT:   %18 = const 0x3 : i2
# CHECK-NEXT:   %19 = icmp eq %2, %18 : i1
# CHECK-NEXT:   %20 = mux %19, %3, %8 : i2
# CHECK-NEXT:   %21 = extract %4, 1 : i1
# CHECK-NEXT:   %22 = extract %4, 0 : i1
# CHECK-NEXT:   %23 = mux %22, %8, %7 : i2
# CHECK-NEXT:   %24 = mux %22, %6, %5 : i2
# CHECK-NEXT:   %25 = mux %21, %23, %24 : i2
# CHECK-NEXT: }
