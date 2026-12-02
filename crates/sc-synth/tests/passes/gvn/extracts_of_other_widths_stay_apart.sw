# RUN: word(gvn)
# MUTATE: gvn.drop_width
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = extract %0, 0 : i2
  %2 = extract %0, 0 : i3
  output "x" %1
  output "y" %2
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = extract %0, 0 : i2
# CHECK-NEXT:   %2 = extract %0, 0 : i3
# CHECK-NEXT:   output "x" %1
# CHECK-NEXT:   output "y" %2
# CHECK-NEXT: }
