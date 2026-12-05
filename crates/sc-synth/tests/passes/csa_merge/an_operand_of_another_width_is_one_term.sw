# RUN: word(csa_merge)
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = input "w" : i8
  %3 = extract %2, 2 : i4
  %4 = add %0, %3 : i4
  %5 = add %4, %1 : i4
  output "y" %5
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   %2 = input "w" : i8
# CHECK-NEXT:   %3 = extract %2, 2 : i4
# CHECK-NEXT:   %4 = macc add %0, add %3, add %1 : i4
# CHECK-NEXT:   output "y" %4
# CHECK-NEXT: }
