# RUN: word(retype_array_reg)
# MUTATE: retype_array_reg.wrong_element_width
# MUTATE: retype_array_reg.concat_order
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "s" : i4
  %2 = input "wd" : i2
  %3 = input "ra" : i2
  %4 = reg "q[7:0]" %0, %19 : i8
  %5 = bitcast %4 : !array<4 x i2>
  %6 = array_get %5, %3 : i2 anchor 0
  %7 = extract %4, 0 : i2
  %8 = extract %4, 2 : i2
  %9 = extract %4, 4 : i2
  %10 = extract %4, 6 : i2
  %11 = extract %1, 0 : i1
  %12 = extract %1, 1 : i1
  %13 = extract %1, 2 : i1
  %14 = extract %1, 3 : i1
  %15 = mux %11, %2, %7 : i2
  %16 = mux %12, %2, %8 : i2
  %17 = mux %13, %2, %9 : i2
  %18 = mux %14, %2, %10 : i2
  %19 = concat %18, %17, %16, %15 : i8
  output "rd" %6
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "s" : i4
# CHECK-NEXT:   %2 = input "wd" : i2
# CHECK-NEXT:   %3 = input "ra" : i2
# CHECK-NEXT:   output "rd" %4
# CHECK-NEXT:   %4 = array_get %21, %3 : i2 anchor 0
# CHECK-NEXT:   %5 = extract %1, 0 : i1
# CHECK-NEXT:   %6 = extract %1, 1 : i1
# CHECK-NEXT:   %7 = extract %1, 2 : i1
# CHECK-NEXT:   %8 = extract %1, 3 : i1
# CHECK-NEXT:   %9 = const 0x0 : i2
# CHECK-NEXT:   %10 = array_get %21, %9 : i2
# CHECK-NEXT:   %11 = mux %5, %2, %10 : i2
# CHECK-NEXT:   %12 = const 0x1 : i2
# CHECK-NEXT:   %13 = array_get %21, %12 : i2
# CHECK-NEXT:   %14 = mux %6, %2, %13 : i2
# CHECK-NEXT:   %15 = const 0x2 : i2
# CHECK-NEXT:   %16 = array_get %21, %15 : i2
# CHECK-NEXT:   %17 = mux %7, %2, %16 : i2
# CHECK-NEXT:   %18 = const 0x3 : i2
# CHECK-NEXT:   %19 = array_get %21, %18 : i2
# CHECK-NEXT:   %20 = mux %8, %2, %19 : i2
# CHECK-NEXT:   %21 = reg "q[1:0],q[3:2],q[5:4],q[7:6]" %0, %22 : !array<4 x i2>
# CHECK-NEXT:   %22 = array_create %11, %14, %17, %20 : !array<4 x i2>
# CHECK-NEXT: }
