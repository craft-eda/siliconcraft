# RUN: word(canonicalize)
# MUTATE: fold.array_get_wraps_index
sc.word 1
module "top" {
  %0 = input "a" : i2
  %1 = input "b" : i2
  %2 = input "c" : i2
  %3 = input "i" : i2
  %4 = input "v" : i2
  %5 = const 0x3 : i2
  %6 = const 0x1 : i2
  %7 = array_create %0, %1, %2 : !array<3 x i2>
  %8 = array_get %7, %3 : i2
  %9 = array_get %7, %5 : i2
  %10 = array_inject %7, %3, %4 : !array<3 x i2>
  %11 = array_get %10, %6 : i2
  output "var" %8
  output "past" %9
  output "inj" %11
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i2
# CHECK-NEXT:   %1 = input "b" : i2
# CHECK-NEXT:   %2 = input "c" : i2
# CHECK-NEXT:   %3 = input "i" : i2
# CHECK-NEXT:   %4 = input "v" : i2
# CHECK-NEXT:   %5 = const 0x3 : i2
# CHECK-NEXT:   %6 = const 0x1 : i2
# CHECK-NEXT:   %7 = array_create %0, %1, %2 : !array<3 x i2>
# CHECK-NEXT:   %8 = array_get %7, %3 : i2
# CHECK-NEXT:   %9 = array_get %7, %5 : i2
# CHECK-NEXT:   %10 = array_inject %7, %3, %4 : !array<3 x i2>
# CHECK-NEXT:   %11 = array_get %10, %6 : i2
# CHECK-NEXT:   output "var" %8
# CHECK-NEXT:   output "past" %9
# CHECK-NEXT:   output "inj" %11
# CHECK-NEXT: }
