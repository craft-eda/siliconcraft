# RUN: word(expand_array_get)
sc.word 1
module "top" {
  %0 = input "e0" : i2
  %1 = array_create %0, %0, %0, %0 : !array<4 x i2>
  %2 = input "i" : i2
  %3 = array_get %1, %2 : i2 anchor 0
  output "o" %3
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "e0" : i2
# CHECK-NEXT:   %1 = input "i" : i2
# CHECK-NEXT:   output "o" %0
# CHECK-NEXT: }
