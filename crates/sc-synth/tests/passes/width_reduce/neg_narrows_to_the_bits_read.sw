# RUN: word(width_reduce)
# MUTATE: width_reduce.neg_narrow
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = neg %0 : i4
  %2 = extract %1, 0 : i3
  output "o0" %2
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   output "o0" %4
# CHECK-NEXT:   %1 = extract %0, 0 : i3
# CHECK-NEXT:   %2 = neg %1 : i3
# CHECK-NEXT:   %3 = zext %2 : i4
# CHECK-NEXT:   %4 = extract %3, 0 : i3
# CHECK-NEXT: }
