# RUN: word(canonicalize)
# MUTATE: fold.array_get_inject_keeps_dontcare
sc.word 1
module "top" {
  %0 = input "a" : i2
  %1 = input "b" : i2
  %2 = dontcare : i2
  %3 = const 0x1 : i1
  %4 = array_create %0, %1 : !array<2 x i2>
  %5 = array_inject %4, %3, %2 : !array<2 x i2>
  %6 = array_get %5, %3 : i2
  %7 = bitcast %5 : i4
  output "g" %6
  output "c" %7
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i2
# CHECK-NEXT:   %1 = input "b" : i2
# CHECK-NEXT:   %2 = dontcare : i2
# CHECK-NEXT:   %3 = const 0x1 : i1
# CHECK-NEXT:   %4 = array_create %0, %1 : !array<2 x i2>
# CHECK-NEXT:   %5 = array_inject %4, %3, %2 : !array<2 x i2>
# CHECK-NEXT:   %6 = array_get %5, %3 : i2
# CHECK-NEXT:   %7 = bitcast %5 : i4
# CHECK-NEXT:   output "g" %6
# CHECK-NEXT:   output "c" %7
# CHECK-NEXT: }
