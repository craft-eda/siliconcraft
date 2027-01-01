# RUN: word(flatten_array_reg)
# MUTATE: flatten_array_reg.forward_any_index
# MUTATE: flatten_array_reg.slot_major
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "we" : i1
  %2 = input "r" : i2
  %3 = input "s" : i1
  %4 = input "d" : i3
  %5 = input "ra" : i2
  %6 = input "s2" : i1
  %7 = reg "m[3:0][0:1][3:0]" %0, %29 en %1 : !array<4 x i8>
  %8 = array_get %7, %2 : i8 anchor 0
  %9 = bitcast %8 : !array<2 x i4>
  %10 = array_get %9, %3 : i4 anchor 1
  %11 = extract %10, 0 : i3
  %12 = const 0x1 : i1
  %13 = concat %12, %11 : i4
  %14 = array_inject %9, %3, %13 : !array<2 x i4>
  %15 = bitcast %14 : i8
  %16 = array_inject %7, %2, %15 : !array<4 x i8>
  %17 = array_get %16, %2 : i8 anchor 2
  %18 = bitcast %17 : !array<2 x i4>
  %19 = array_get %18, %3 : i4 anchor 3
  %20 = extract %19, 3 : i1
  %21 = concat %20, %4 : i4
  %22 = array_inject %18, %3, %21 : !array<2 x i4>
  %23 = bitcast %22 : i8
  %24 = array_inject %16, %2, %23 : !array<4 x i8>
  %25 = array_get %16, %5 : i8 anchor 4
  %26 = bitcast %25 : !array<2 x i4>
  %27 = array_get %26, %6 : i4 anchor 5
  %28 = array_get %24, %5 : i8 anchor 6
  %29 = mux %1, %24, %7 : !array<4 x i8>
  output "o" %28
  output "p" %27
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "we" : i1
# CHECK-NEXT:   %2 = input "r" : i2
# CHECK-NEXT:   %3 = input "s" : i1
# CHECK-NEXT:   %4 = input "d" : i3
# CHECK-NEXT:   %5 = input "ra" : i2
# CHECK-NEXT:   %6 = input "s2" : i1
# CHECK-NEXT:   output "o" %17
# CHECK-NEXT:   output "p" %21
# CHECK-NEXT:   %7 = concat %2, %3 : i3
# CHECK-NEXT:   %8 = array_get %18, %7 : i4 anchor 1
# CHECK-NEXT:   %9 = extract %8, 0 : i3
# CHECK-NEXT:   %10 = const 0x1 : i1
# CHECK-NEXT:   %11 = concat %10, %9 : i4
# CHECK-NEXT:   %12 = extract %11, 3 : i1
# CHECK-NEXT:   %13 = concat %12, %4 : i4
# CHECK-NEXT:   %14 = array_inject %18, %7, %11 : !array<8 x i4>
# CHECK-NEXT:   %15 = array_inject %14, %7, %13 : !array<8 x i4>
# CHECK-NEXT:   %16 = bitcast %15 : !array<4 x i8>
# CHECK-NEXT:   %17 = array_get %16, %5 : i8 anchor 6
# CHECK-NEXT:   %18 = reg "m[3][1][3:0],m[3][0][3:0],m[2][1][3:0],m[2][0][3:0],m[1][1][3:0],m[1][0][3:0],m[0][1][3:0],m[0][0][3:0]" %0, %19 en %1 : !array<8 x i4>
# CHECK-NEXT:   %19 = mux %1, %15, %18 : !array<8 x i4>
# CHECK-NEXT:   %20 = concat %5, %6 : i3
# CHECK-NEXT:   %21 = array_get %14, %20 : i4 anchor 5
# CHECK-NEXT: }
