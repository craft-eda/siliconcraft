# RUN: word(csa_merge)
# MUTATE: csa_merge.product_corners_unsorted
sc.word 1
module "top" {
  %0 = input "a" : i3
  %1 = input "c" : i8
  %2 = input "d" : i8
  %3 = const 0x7 : i3
  %4 = mul %0, %3 : i3
  %5 = sext %4 : i8
  %6 = add %5, %1 : i8
  %7 = add %6, %2 : i8
  output "y" %7
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i3
# CHECK-NEXT:   %1 = input "c" : i8
# CHECK-NEXT:   %2 = input "d" : i8
# CHECK-NEXT:   %3 = const 0x7 : i3
# CHECK-NEXT:   %4 = mul %0, %3 : i3
# CHECK-NEXT:   %5 = macc add %4 sext, add %1, add %2 : i8
# CHECK-NEXT:   output "y" %5
# CHECK-NEXT: }
