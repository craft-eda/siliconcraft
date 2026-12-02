# RUN: word(expand_array_get)
sc.word 1
module "top" {
  %0 = input "e0" : i2
  %1 = input "e1" : i2
  %2 = input "e2" : i2
  %3 = input "e3" : i2
  %4 = array_create %0, %1, %2, %3 : !array<4 x i2>
  %5 = const 0x6 : i3
  %6 = array_get %4, %5 : i2 anchor 0
  output "o" %6
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "e0" : i2
# CHECK-NEXT:   %1 = input "e1" : i2
# CHECK-NEXT:   %2 = input "e2" : i2
# CHECK-NEXT:   %3 = input "e3" : i2
# CHECK-NEXT:   output "o" %4
# CHECK-NEXT:   %4 = undef : i2 anchor 0 high
# CHECK-NEXT: }
