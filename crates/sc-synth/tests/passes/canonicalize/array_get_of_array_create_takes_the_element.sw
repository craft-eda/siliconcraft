# RUN: word(canonicalize)
# MUTATE: fold.array_get_create_off_by_one
sc.word 1
module "top" {
  %0 = input "a" : i2
  %1 = input "b" : i2
  %2 = input "c" : i2
  %3 = const 0x1 : i2
  %4 = array_create %0, %1, %2 : !array<3 x i2>
  %5 = array_get %4, %3 : i2
  output "o" %5
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i2
# CHECK-NEXT:   %1 = input "b" : i2
# CHECK-NEXT:   %2 = input "c" : i2
# CHECK-NEXT:   %3 = const 0x1 : i2
# CHECK-NEXT:   output "o" %1
# CHECK-NEXT: }
