# RUN: word(sroa)
sc.word 1
module "top" {
  %0 = input "x" : i2
  %1 = input "y" : i2
  %2 = array_create %0, %1 : !array<2 x i2>
  %3 = input "i" : i1
  %4 = array_get %2, %3 : i2 anchor 0
  output "o" %4
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "x" : i2
# CHECK-NEXT:   %1 = input "y" : i2
# CHECK-NEXT:   %2 = array_create %0, %1 : !array<2 x i2>
# CHECK-NEXT:   %3 = input "i" : i1
# CHECK-NEXT:   %4 = array_get %2, %3 : i2 anchor 0
# CHECK-NEXT:   output "o" %4
# CHECK-NEXT: }
