# RUN: word(gvn)
# MUTATE: gvn.drop_alias
sc.word 1
module "top" {
  %0 = input "a" : i8
  %1 = input "s" : i3
  %2 = shiftx %0, %1 : i2 anchor 9
  %3 = shiftx %0, %1 : i2 anchor 3
  output "g0" %2
  output "g1" %3
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i8
# CHECK-NEXT:   %1 = input "s" : i3
# CHECK-NEXT:   %2 = shiftx %0, %1 : i2 anchor 3
# CHECK-NEXT:   output "g0" %2
# CHECK-NEXT:   output "g1" %2
# CHECK-NEXT: }
# CHECK-NEXT: // undef: top anchor 9 = alias 3
