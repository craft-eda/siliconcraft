# RUN: word(csa_merge)
# MUTATE: csa_merge.shift_dropped
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = input "c" : i4
  %3 = const 0x2 : i4
  %4 = shl %1, %3 : i4
  %5 = add %0, %4 : i4
  %6 = add %5, %2 : i4
  output "y" %6
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   %2 = input "c" : i4
# CHECK-NEXT:   %3 = const 0x2 : i4
# CHECK-NEXT:   %4 = macc add %0, add %1 shl 2, add %2 : i4
# CHECK-NEXT:   output "y" %4
# CHECK-NEXT: }
