# RUN: word(flatten_array_reg)
# MUTATE: flatten_array_reg.reset_value
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "rst" : i1
  %2 = input "r" : i2
  %3 = input "s" : i1
  %4 = input "d" : i3
  %5 = input "flush" : i1
  %6 = input "ra" : i2
  %7 = const 0x5a5a5a5a : !array<4 x i8>
  %8 = reg "m[3:0][0:1][3:0]" %0, %24 rst async %1, %7 : !array<4 x i8>
  %9 = array_get %8, %2 : i8 anchor 0
  %10 = bitcast %9 : !array<2 x i4>
  %11 = const 0x1 : i1
  %12 = concat %11, %4 : i4
  %13 = array_inject %10, %3, %12 : !array<2 x i4>
  %14 = bitcast %13 : i8
  %15 = array_inject %8, %2, %14 : !array<4 x i8>
  %16 = bitcast %15 : i32
  %17 = extract %16, 0 : i3
  %18 = extract %16, 3 : i1
  %19 = const 0x0 : i1
  %20 = mux %5, %19, %18 : i1
  %21 = extract %16, 4 : i28
  %22 = concat %21, %20, %17 : i32
  %23 = array_get %8, %6 : i8 anchor 1
  %24 = bitcast %22 : !array<4 x i8>
  output "o" %23
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "rst" : i1
# CHECK-NEXT:   %2 = input "r" : i2
# CHECK-NEXT:   %3 = input "s" : i1
# CHECK-NEXT:   %4 = input "d" : i3
# CHECK-NEXT:   %5 = input "flush" : i1
# CHECK-NEXT:   %6 = input "ra" : i2
# CHECK-NEXT:   output "o" %19
# CHECK-NEXT:   %7 = const 0x1 : i1
# CHECK-NEXT:   %8 = concat %7, %4 : i4
# CHECK-NEXT:   %9 = concat %2, %3 : i3
# CHECK-NEXT:   %10 = array_inject %21, %9, %8 : !array<8 x i4>
# CHECK-NEXT:   %11 = bitcast %10 : i32
# CHECK-NEXT:   %12 = extract %11, 0 : i3
# CHECK-NEXT:   %13 = extract %11, 3 : i1
# CHECK-NEXT:   %14 = const 0x0 : i1
# CHECK-NEXT:   %15 = mux %5, %14, %13 : i1
# CHECK-NEXT:   %16 = extract %11, 4 : i28
# CHECK-NEXT:   %17 = concat %16, %15, %12 : i32
# CHECK-NEXT:   %18 = bitcast %21 : !array<4 x i8>
# CHECK-NEXT:   %19 = array_get %18, %6 : i8 anchor 1
# CHECK-NEXT:   %20 = const 0x5a5a5a5a : !array<8 x i4>
# CHECK-NEXT:   %21 = reg "m[3][1][3:0],m[3][0][3:0],m[2][1][3:0],m[2][0][3:0],m[1][1][3:0],m[1][0][3:0],m[0][1][3:0],m[0][0][3:0]" %0, %22 rst async %1, %20 : !array<8 x i4>
# CHECK-NEXT:   %22 = bitcast %17 : !array<8 x i4>
# CHECK-NEXT: }
