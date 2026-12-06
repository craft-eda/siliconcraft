# RUN: word(retype_array_reg)
# MUTATE: retype_array_reg.skip_grid_check
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "a" : i2
  %2 = input "b" : i2
  %3 = input "c" : i2
  %4 = input "d" : i2
  %5 = reg "q[7:0]" %0, %6 : i8
  %6 = concat %4, %3, %2, %1 : i8
  %7 = extract %5, 0 : i2
  %8 = extract %5, 2 : i4
  %9 = zext %7 : i4
  %10 = xor %9, %8 : i4
  output "o" %10
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "a" : i2
# CHECK-NEXT:   %2 = input "b" : i2
# CHECK-NEXT:   %3 = input "c" : i2
# CHECK-NEXT:   %4 = input "d" : i2
# CHECK-NEXT:   %5 = reg "q[7:0]" %0, %6 : i8
# CHECK-NEXT:   %6 = concat %4, %3, %2, %1 : i8
# CHECK-NEXT:   %7 = extract %5, 0 : i2
# CHECK-NEXT:   %8 = extract %5, 2 : i4
# CHECK-NEXT:   %9 = zext %7 : i4
# CHECK-NEXT:   %10 = xor %9, %8 : i4
# CHECK-NEXT:   output "o" %10
# CHECK-NEXT: }
