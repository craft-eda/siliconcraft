# RUN: word(csa_merge)
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = input "c" : i4
  %3 = mul %0, %1 : i4
  %4 = const 0x4 : i4
  %5 = shl %2, %4 : i4
  %6 = add %3, %5 : i4
  output "y" %6
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   %2 = input "c" : i4
# CHECK-NEXT:   %3 = const 0x4 : i4
# CHECK-NEXT:   %4 = macc add %0 mul %1 : i4
# CHECK-NEXT:   output "y" %4
# CHECK-NEXT: }
