# RUN: word(canonicalize)
sc.word 1
module "top" {
  %0 = input "a" : i2
  %1 = input "b" : i2
  %2 = input "c" : i2
  %3 = const 0x1 : i1
  %4 = zext %3 : i2
  %5 = const 0x0 : i2
  %6 = add %3, %3 : i1
  %7 = array_create %0, %1, %2 : !array<3 x i2>
  %8 = array_get %7, %4 : i2
  %9 = array_inject %7, %4, %2 : !array<3 x i2>
  %10 = zext %6 : i2
  %11 = array_get %9, %10 : i2
  output "z" %8
  output "i" %11
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i2
# CHECK-NEXT:   %1 = input "b" : i2
# CHECK-NEXT:   %2 = input "c" : i2
# CHECK-NEXT:   output "z" %1
# CHECK-NEXT:   output "i" %0
# CHECK-NEXT:   %3 = const 0x0 : i2
# CHECK-NEXT:   %4 = const 0x1 : i2
# CHECK-NEXT: }
