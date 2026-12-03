# RUN: word(expand_shiftx)
sc.word 1
module "top" {
  %0 = input "a" : i8
  %1 = const 0x9 : i4
  %2 = shiftx %0, %1 : i3 anchor 0
  output "o" %2
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i8
# CHECK-NEXT:   output "o" %1
# CHECK-NEXT:   %1 = undef : i3 anchor 0 high
# CHECK-NEXT: }
