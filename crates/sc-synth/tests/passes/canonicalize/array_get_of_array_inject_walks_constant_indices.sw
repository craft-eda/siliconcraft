# RUN: word(canonicalize)
# MUTATE: fold.array_get_inject_always_hit
# MUTATE: fold.array_get_create_off_by_one
sc.word 1
module "top" {
  %0 = input "a" : i2
  %1 = input "b" : i2
  %2 = input "c" : i2
  %3 = input "v" : i2
  %4 = const 0x1 : i2
  %5 = const 0x2 : i2
  %6 = const 0x3 : i2
  %7 = array_create %0, %1, %2 : !array<3 x i2>
  %8 = array_inject %7, %4, %3 : !array<3 x i2>
  %9 = array_inject %8, %6, %0 : !array<3 x i2>
  %10 = array_get %9, %4 : i2
  %11 = array_get %9, %5 : i2
  output "hit" %10
  output "past" %11
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i2
# CHECK-NEXT:   %1 = input "b" : i2
# CHECK-NEXT:   %2 = input "c" : i2
# CHECK-NEXT:   %3 = input "v" : i2
# CHECK-NEXT:   %4 = const 0x1 : i2
# CHECK-NEXT:   %5 = const 0x2 : i2
# CHECK-NEXT:   %6 = const 0x3 : i2
# CHECK-NEXT:   output "hit" %3
# CHECK-NEXT:   output "past" %2
# CHECK-NEXT: }
