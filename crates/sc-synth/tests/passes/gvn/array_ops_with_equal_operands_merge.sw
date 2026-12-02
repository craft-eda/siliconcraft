# RUN: word(gvn)
sc.word 1
module "top" {
  %0 = input "a" : i2
  %1 = input "b" : i2
  %2 = input "i" : i1
  %3 = array_create %0, %1 : !array<2 x i2>
  %4 = array_create %0, %1 : !array<2 x i2>
  %5 = array_get %3, %2 : i2
  %6 = array_get %4, %2 : i2
  %7 = array_inject %3, %2, %1 : !array<2 x i2>
  %8 = array_inject %4, %2, %1 : !array<2 x i2>
  %9 = bitcast %7 : i4
  %10 = bitcast %8 : i4
  output "g0" %5
  output "g1" %6
  output "c0" %9
  output "c1" %10
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i2
# CHECK-NEXT:   %1 = input "b" : i2
# CHECK-NEXT:   %2 = input "i" : i1
# CHECK-NEXT:   %3 = array_create %0, %1 : !array<2 x i2>
# CHECK-NEXT:   %4 = array_get %3, %2 : i2
# CHECK-NEXT:   %5 = array_inject %3, %2, %1 : !array<2 x i2>
# CHECK-NEXT:   %6 = bitcast %5 : i4
# CHECK-NEXT:   output "g0" %4
# CHECK-NEXT:   output "g1" %4
# CHECK-NEXT:   output "c0" %6
# CHECK-NEXT:   output "c1" %6
# CHECK-NEXT: }
