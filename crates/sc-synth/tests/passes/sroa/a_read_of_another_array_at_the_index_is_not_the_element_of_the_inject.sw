# RUN: word(sroa)
# MUTATE: sroa.subst_any_array
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "we" : i1
  %2 = input "a" : i2
  %3 = reg "m[0:3][1:0]" %0, %7 en %1 : !array<4 x i2>
  %4 = reg "n[0:3][1:0]" %0, %4 : !array<4 x i2>
  %5 = array_get %4, %2 : i2 anchor 0
  %6 = or %5, %5 : i2
  %7 = array_inject %3, %2, %6 : !array<4 x i2>
  %8 = input "ra" : i2
  %9 = array_get %3, %8 : i2 anchor 1
  output "o" %9
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "we" : i1
# CHECK-NEXT:   %2 = input "a" : i2
# CHECK-NEXT:   %3 = input "ra" : i2
# CHECK-NEXT:   output "o" %24
# CHECK-NEXT:   %4 = array_create %25, %26, %27, %28 : !array<4 x i2>
# CHECK-NEXT:   %5 = array_get %4, %2 : i2 anchor 0
# CHECK-NEXT:   %6 = or %5, %5 : i2
# CHECK-NEXT:   %7 = reg "m[0][1:0]" %0, %13 en %1 : i2
# CHECK-NEXT:   %8 = reg "m[1][1:0]" %0, %16 en %1 : i2
# CHECK-NEXT:   %9 = reg "m[2][1:0]" %0, %19 en %1 : i2
# CHECK-NEXT:   %10 = reg "m[3][1:0]" %0, %22 en %1 : i2
# CHECK-NEXT:   %11 = const 0x0 : i2
# CHECK-NEXT:   %12 = icmp eq %2, %11 : i1
# CHECK-NEXT:   %13 = mux %12, %6, %7 : i2
# CHECK-NEXT:   %14 = const 0x1 : i2
# CHECK-NEXT:   %15 = icmp eq %2, %14 : i1
# CHECK-NEXT:   %16 = mux %15, %6, %8 : i2
# CHECK-NEXT:   %17 = const 0x2 : i2
# CHECK-NEXT:   %18 = icmp eq %2, %17 : i1
# CHECK-NEXT:   %19 = mux %18, %6, %9 : i2
# CHECK-NEXT:   %20 = const 0x3 : i2
# CHECK-NEXT:   %21 = icmp eq %2, %20 : i1
# CHECK-NEXT:   %22 = mux %21, %6, %10 : i2
# CHECK-NEXT:   %23 = array_create %7, %8, %9, %10 : !array<4 x i2>
# CHECK-NEXT:   %24 = array_get %23, %3 : i2 anchor 1
# CHECK-NEXT:   %25 = reg "n[0][1:0]" %0, %25 : i2
# CHECK-NEXT:   %26 = reg "n[1][1:0]" %0, %26 : i2
# CHECK-NEXT:   %27 = reg "n[2][1:0]" %0, %27 : i2
# CHECK-NEXT:   %28 = reg "n[3][1:0]" %0, %28 : i2
# CHECK-NEXT: }
