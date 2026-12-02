# RUN: word(canonicalize)
# MUTATE: fold.array_get_keeps_dontcare
sc.word 1
module "top" {
  %0 = input "a" : i2
  %1 = dontcare : i2
  %2 = const 0x0 : i1
  %3 = array_create %1, %0 : !array<2 x i2>
  %4 = array_get %3, %2 : i2
  %5 = bitcast %3 : i4
  output "g" %4
  output "c" %5
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i2
# CHECK-NEXT:   %1 = dontcare : i2
# CHECK-NEXT:   %2 = const 0x0 : i1
# CHECK-NEXT:   %3 = array_create %1, %0 : !array<2 x i2>
# CHECK-NEXT:   %4 = array_get %3, %2 : i2
# CHECK-NEXT:   %5 = bitcast %3 : i4
# CHECK-NEXT:   output "g" %4
# CHECK-NEXT:   output "c" %5
# CHECK-NEXT: }
