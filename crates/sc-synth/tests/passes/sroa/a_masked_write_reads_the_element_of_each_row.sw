# RUN: word(sroa)
# MUTATE: sroa.skip_subst
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "we" : i1
  %2 = input "a" : i2
  %3 = input "d" : i4
  %4 = reg "m[0:3][3:0]" %0, %11 en %1 : !array<4 x i4>
  %5 = array_get %4, %2 : i4 anchor 0
  %6 = const 0x3 : i4
  %7 = and %3, %6 : i4
  %8 = not %6 : i4
  %9 = and %5, %8 : i4
  %10 = or %7, %9 : i4
  %11 = array_inject %4, %2, %10 : !array<4 x i4>
  %12 = input "ra" : i2
  %13 = array_get %4, %12 : i4 anchor 1
  output "o" %13
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "we" : i1
# CHECK-NEXT:   %2 = input "a" : i2
# CHECK-NEXT:   %3 = input "d" : i4
# CHECK-NEXT:   %4 = input "ra" : i2
# CHECK-NEXT:   output "o" %33
# CHECK-NEXT:   %5 = const 0x3 : i4
# CHECK-NEXT:   %6 = and %3, %5 : i4
# CHECK-NEXT:   %7 = not %5 : i4
# CHECK-NEXT:   %8 = reg "m[0][3:0]" %0, %16 en %1 : i4
# CHECK-NEXT:   %9 = reg "m[1][3:0]" %0, %21 en %1 : i4
# CHECK-NEXT:   %10 = reg "m[2][3:0]" %0, %26 en %1 : i4
# CHECK-NEXT:   %11 = reg "m[3][3:0]" %0, %31 en %1 : i4
# CHECK-NEXT:   %12 = and %8, %7 : i4
# CHECK-NEXT:   %13 = or %6, %12 : i4
# CHECK-NEXT:   %14 = const 0x0 : i2
# CHECK-NEXT:   %15 = icmp eq %2, %14 : i1
# CHECK-NEXT:   %16 = mux %15, %13, %8 : i4
# CHECK-NEXT:   %17 = and %9, %7 : i4
# CHECK-NEXT:   %18 = or %6, %17 : i4
# CHECK-NEXT:   %19 = const 0x1 : i2
# CHECK-NEXT:   %20 = icmp eq %2, %19 : i1
# CHECK-NEXT:   %21 = mux %20, %18, %9 : i4
# CHECK-NEXT:   %22 = and %10, %7 : i4
# CHECK-NEXT:   %23 = or %6, %22 : i4
# CHECK-NEXT:   %24 = const 0x2 : i2
# CHECK-NEXT:   %25 = icmp eq %2, %24 : i1
# CHECK-NEXT:   %26 = mux %25, %23, %10 : i4
# CHECK-NEXT:   %27 = and %11, %7 : i4
# CHECK-NEXT:   %28 = or %6, %27 : i4
# CHECK-NEXT:   %29 = const 0x3 : i2
# CHECK-NEXT:   %30 = icmp eq %2, %29 : i1
# CHECK-NEXT:   %31 = mux %30, %28, %11 : i4
# CHECK-NEXT:   %32 = array_create %8, %9, %10, %11 : !array<4 x i4>
# CHECK-NEXT:   %33 = array_get %32, %4 : i4 anchor 1
# CHECK-NEXT: }
