# RUN: word(width_reduce)
# MUTATE: width_reduce.mul_narrow
sc.word 1
module "vhdl_resize_mul" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = extract %0, 0 : i2
  %3 = zext %2 : i6
  %4 = extract %1, 0 : i2
  %5 = zext %4 : i6
  %6 = mul %3, %5 : i6
  %7 = extract %6, 0 : i4
  output "y" %7
}
# CHECK: sc.word 1
# CHECK-NEXT: module "vhdl_resize_mul" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   output "y" %8
# CHECK-NEXT:   %2 = extract %0, 0 : i2
# CHECK-NEXT:   %3 = extract %1, 0 : i2
# CHECK-NEXT:   %4 = zext %2 : i4
# CHECK-NEXT:   %5 = zext %3 : i4
# CHECK-NEXT:   %6 = mul %4, %5 : i4
# CHECK-NEXT:   %7 = zext %6 : i6
# CHECK-NEXT:   %8 = extract %7, 0 : i4
# CHECK-NEXT: }
