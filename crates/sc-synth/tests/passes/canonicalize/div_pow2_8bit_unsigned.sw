# RUN: word(canonicalize)
# MUTATE: fold.div_pow2_u_off
sc.word 1
module "top" {
  %0 = input "a" : i8
  %1 = const 0x8 : i8
  %2 = divu %0, %1 : i8
  output "y" %2
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i8
# CHECK-NEXT:   output "y" %2
# CHECK-NEXT:   %1 = extract %0, 3 : i5
# CHECK-NEXT:   %2 = zext %1 : i8
# CHECK-NEXT: }
