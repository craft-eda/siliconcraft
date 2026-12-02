# RUN: word(gvn)
# MUTATE: gvn.drop_elem_width
sc.word 1
module "top" {
  %0 = input "a" : i8
  %1 = bitcast %0 : !array<4 x i2>
  %2 = bitcast %0 : !array<2 x i4>
  %3 = bitcast %0 : !array<4 x i2>
  %4 = bitcast %1 : i8
  %5 = bitcast %2 : i8
  %6 = bitcast %3 : i8
  output "x" %4
  output "y" %5
  output "z" %6
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i8
# CHECK-NEXT:   %1 = bitcast %0 : !array<4 x i2>
# CHECK-NEXT:   %2 = bitcast %0 : !array<2 x i4>
# CHECK-NEXT:   %3 = bitcast %1 : i8
# CHECK-NEXT:   %4 = bitcast %2 : i8
# CHECK-NEXT:   output "x" %3
# CHECK-NEXT:   output "y" %4
# CHECK-NEXT:   output "z" %3
# CHECK-NEXT: }
