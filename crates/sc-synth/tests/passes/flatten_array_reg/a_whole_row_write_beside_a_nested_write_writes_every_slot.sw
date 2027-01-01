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
# CHECK-NEXT:   output "p" %48
# CHECK-NEXT:   output "q" %49
# CHECK-NEXT:   %8 = bitcast %50 : !array<4 x i8>
# CHECK-NEXT:   %9 = array_get %8, %5 : i8 anchor 1
# CHECK-NEXT:   %10 = const 0x0 : i2
# CHECK-NEXT:   %11 = icmp eq %5, %10 : i1
# CHECK-NEXT:   %12 = extract %6, 0 : i4
# CHECK-NEXT:   %13 = concat %2, %3 : i3
# CHECK-NEXT:   %14 = array_inject %50, %13, %4 : !array<8 x i4>
# CHECK-NEXT:   %15 = const 0x0 : i3
# CHECK-NEXT:   %16 = array_get %14, %15 : i4
# CHECK-NEXT:   %17 = mux %11, %12, %16 : i4
# CHECK-NEXT:   %18 = extract %6, 4 : i4
# CHECK-NEXT:   %19 = const 0x1 : i3
# CHECK-NEXT:   %20 = array_get %14, %19 : i4
# CHECK-NEXT:   %21 = mux %11, %18, %20 : i4
# CHECK-NEXT:   %22 = const 0x1 : i2
# CHECK-NEXT:   %23 = icmp eq %5, %22 : i1
# CHECK-NEXT:   %24 = const 0x2 : i3
# CHECK-NEXT:   %25 = array_get %14, %24 : i4
# CHECK-NEXT:   %26 = mux %23, %12, %25 : i4
# CHECK-NEXT:   %27 = const 0x3 : i3
# CHECK-NEXT:   %28 = array_get %14, %27 : i4
# CHECK-NEXT:   %29 = mux %23, %18, %28 : i4
# CHECK-NEXT:   %30 = const 0x2 : i2
# CHECK-NEXT:   %31 = icmp eq %5, %30 : i1
# CHECK-NEXT:   %32 = const 0x4 : i3
# CHECK-NEXT:   %33 = array_get %14, %32 : i4
# CHECK-NEXT:   %34 = mux %31, %12, %33 : i4
# CHECK-NEXT:   %35 = const 0x5 : i3
# CHECK-NEXT:   %36 = array_get %14, %35 : i4
# CHECK-NEXT:   %37 = mux %31, %18, %36 : i4
# CHECK-NEXT:   %38 = const 0x3 : i2
# CHECK-NEXT:   %39 = icmp eq %5, %38 : i1
# CHECK-NEXT:   %40 = const 0x6 : i3
# CHECK-NEXT:   %41 = array_get %14, %40 : i4
# CHECK-NEXT:   %42 = mux %39, %12, %41 : i4
# CHECK-NEXT:   %43 = const 0x7 : i3
# CHECK-NEXT:   %44 = array_get %14, %43 : i4
# CHECK-NEXT:   %45 = mux %39, %18, %44 : i4
# CHECK-NEXT:   %46 = array_create %17, %21, %26, %29, %34, %37, %42, %45 : !array<8 x i4>
# CHECK-NEXT:   %47 = bitcast %46 : !array<4 x i8>
# CHECK-NEXT:   %48 = array_get %47, %5 : i8 anchor 2
# CHECK-NEXT:   %49 = const 0x0 : i8
# CHECK-NEXT:   %50 = reg "m[3][1][3:0],m[3][0][3:0],m[2][1][3:0],m[2][0][3:0],m[1][1][3:0],m[1][0][3:0],m[0][1][3:0],m[0][0][3:0]" %0, %52 en %1 : !array<8 x i4>
# CHECK-NEXT:   %51 = mux %7, %46, %14 : !array<8 x i4>
# CHECK-NEXT:   %52 = mux %1, %51, %50 : !array<8 x i4>
# CHECK-NEXT: }
