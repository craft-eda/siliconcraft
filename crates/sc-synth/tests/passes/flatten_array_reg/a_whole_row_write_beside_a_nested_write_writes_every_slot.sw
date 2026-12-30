# RUN: word(flatten_array_reg)
# MUTATE: flatten_array_reg.first_slot_only
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "we" : i1
  %2 = input "r" : i2
  %3 = input "s" : i1
  %4 = input "d" : i4
  %5 = input "wr" : i2
  %6 = input "row" : i8
  %7 = input "sel" : i1
  %8 = reg "m[3:0][0:1][3:0]" %0, %19 en %1 : !array<4 x i8>
  %9 = array_get %8, %2 : i8 anchor 0
  %10 = bitcast %9 : !array<2 x i4>
  %11 = array_inject %10, %3, %4 : !array<2 x i4>
  %12 = bitcast %11 : i8
  %13 = array_inject %8, %2, %12 : !array<4 x i8>
  %14 = array_inject %13, %5, %6 : !array<4 x i8>
  %15 = array_get %8, %5 : i8 anchor 1
  %16 = array_get %14, %5 : i8 anchor 2
  %17 = mux %7, %14, %13 : !array<4 x i8>
  %18 = const 0x0 : i8
  %19 = mux %1, %17, %8 : !array<4 x i8>
  output "o" %15
  output "p" %16
  output "q" %18
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "we" : i1
# CHECK-NEXT:   %2 = input "r" : i2
# CHECK-NEXT:   %3 = input "s" : i1
# CHECK-NEXT:   %4 = input "d" : i4
# CHECK-NEXT:   %5 = input "wr" : i2
# CHECK-NEXT:   %6 = input "row" : i8
# CHECK-NEXT:   %7 = input "sel" : i1
# CHECK-NEXT:   output "o" %9
# CHECK-NEXT:   output "p" %21
# CHECK-NEXT:   output "q" %22
# CHECK-NEXT:   %8 = bitcast %23 : !array<4 x i8>
# CHECK-NEXT:   %9 = array_get %8, %5 : i8 anchor 1
# CHECK-NEXT:   %10 = concat %2, %3 : i3
# CHECK-NEXT:   %11 = array_inject %23, %10, %4 : !array<8 x i4>
# CHECK-NEXT:   %12 = const 0x0 : i1
# CHECK-NEXT:   %13 = concat %5, %12 : i3
# CHECK-NEXT:   %14 = extract %6, 0 : i4
# CHECK-NEXT:   %15 = array_inject %11, %13, %14 : !array<8 x i4>
# CHECK-NEXT:   %16 = const 0x1 : i1
# CHECK-NEXT:   %17 = concat %5, %16 : i3
# CHECK-NEXT:   %18 = extract %6, 4 : i4
# CHECK-NEXT:   %19 = array_inject %15, %17, %18 : !array<8 x i4>
# CHECK-NEXT:   %20 = bitcast %19 : !array<4 x i8>
# CHECK-NEXT:   %21 = array_get %20, %5 : i8 anchor 2
# CHECK-NEXT:   %22 = const 0x0 : i8
# CHECK-NEXT:   %23 = reg "m[3:0][0:1][3:0]" %0, %25 en %1 : !array<8 x i4>
# CHECK-NEXT:   %24 = mux %7, %19, %11 : !array<8 x i4>
# CHECK-NEXT:   %25 = mux %1, %24, %23 : !array<8 x i4>
# CHECK-NEXT: }
