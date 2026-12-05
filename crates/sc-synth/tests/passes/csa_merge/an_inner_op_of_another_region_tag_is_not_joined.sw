# RUN: word(csa_merge)
sc.word 1
dp_region #0 "p"
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = input "c" : i4
  %3 = add %0, %1 : i4 #0
  %4 = add %3, %2 : i4
  %5 = add %4, %2 : i4
  output "y" %5
}
# CHECK: sc.word 1
# CHECK-NEXT: dp_region #0 "p"
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   %2 = input "c" : i4
# CHECK-NEXT:   %3 = add %0, %1 : i4 #0
# CHECK-NEXT:   %4 = macc add %3, add %2, add %2 : i4
# CHECK-NEXT:   output "y" %4
# CHECK-NEXT: }
