# RUN: word(canonicalize{undef=false})
sc.word 1
module "top" {
  %0 = input "a" : i8
  %1 = input "s" : i3
  %2 = shiftx %0, %1 : i2 anchor 0
  output "o" %2
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i8
# CHECK-NEXT:   %1 = input "s" : i3
# CHECK-NEXT:   %2 = shiftx %0, %1 : i2 anchor 0
# CHECK-NEXT:   output "o" %2
# CHECK-NEXT: }
