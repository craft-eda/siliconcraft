# RUN: word(gvn)
# MUTATE: gvn.drop_alias
sc.word 1
module "top" {
  %0 = input "a" : i2
  %1 = input "b" : i2
  %2 = input "i" : i1
  %3 = array_create %0, %1 : !array<2 x i2>
  %4 = array_create %0, %1 : !array<2 x i2>
  %5 = array_get %3, %2 : i2 anchor 9
  %6 = array_get %4, %2 : i2 anchor 3
  output "g0" %5
  output "g1" %6
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i2
# CHECK-NEXT:   %1 = input "b" : i2
# CHECK-NEXT:   %2 = input "i" : i1
# CHECK-NEXT:   %3 = array_create %0, %1 : !array<2 x i2>
# CHECK-NEXT:   %4 = array_get %3, %2 : i2 anchor 3
# CHECK-NEXT:   output "g0" %4
# CHECK-NEXT:   output "g1" %4
# CHECK-NEXT: }
# CHECK-NEXT: // undef: top anchor 9 = alias 3
