# RUN: word(width_reduce)
# MUTATE: width_reduce.mul_narrow
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = mul %0, %1 : i4
  %3 = extract %2, 0 : i3
  output "o0" %3
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   output "o0" %6
# CHECK-NEXT:   %2 = extract %0, 0 : i3
# CHECK-NEXT:   %3 = extract %1, 0 : i3
# CHECK-NEXT:   %4 = mul %2, %3 : i3
# CHECK-NEXT:   %5 = zext %4 : i4
# CHECK-NEXT:   %6 = extract %5, 0 : i3
# CHECK-NEXT: }
