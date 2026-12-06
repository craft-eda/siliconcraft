# RUN: word(canonicalize)
# MUTATE: fold.mod_pow2_u_off
sc.word 1
module "top" {
  %0 = input "a" : i16
  %1 = const 0x40 : i16
  %2 = modu %0, %1 : i16
  output "y" %2
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i16
# CHECK-NEXT:   output "y" %2
# CHECK-NEXT:   %1 = extract %0, 0 : i6
# CHECK-NEXT:   %2 = zext %1 : i16
# CHECK-NEXT: }
