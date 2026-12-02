# RUN: word(expand_array_get)
# MUTATE: expand_array_get.drop_record
sc.word 1
module "top" {
  %0 = input "e0" : i3
  %1 = array_create %0 : !array<1 x i3>
  %2 = input "i" : i2
  %3 = array_get %1, %2 : i3 anchor 0
  output "o" %3
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "e0" : i3
# CHECK-NEXT:   %1 = input "i" : i2
# CHECK-NEXT:   output "o" %0
# CHECK-NEXT: }
# CHECK-NEXT: // undef: top anchor 0 high = other_arm
