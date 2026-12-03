# RUN: word(expand_shiftx{tree=false})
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
# CHECK-NEXT:   output "o" %6
# CHECK-NEXT:   %2 = undef : i2 anchor 0 pad 0
# CHECK-NEXT:   %3 = concat %2, %0 : i10
# CHECK-NEXT:   %4 = zext %1 : i10
# CHECK-NEXT:   %5 = shru %3, %4 : i10
# CHECK-NEXT:   %6 = extract %5, 0 : i2
# CHECK-NEXT: }
