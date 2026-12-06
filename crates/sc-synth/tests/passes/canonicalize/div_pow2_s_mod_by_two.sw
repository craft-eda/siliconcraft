# RUN: word(canonicalize)
# MUTATE: fold.mod_pow2_s_no_bias
# MUTATE: fold.mod_pow2_s_off
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = const 0x2 : i4
  %2 = mods %0, %1 : i4
  output "y" %2
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   output "y" %7
# CHECK-NEXT:   %1 = extract %0, 3 : i1
# CHECK-NEXT:   %2 = zext %1 : i4
# CHECK-NEXT:   %3 = add %0, %2 : i4
# CHECK-NEXT:   %4 = extract %3, 1 : i3
# CHECK-NEXT:   %5 = const 0x0 : i1
# CHECK-NEXT:   %6 = concat %4, %5 : i4
# CHECK-NEXT:   %7 = sub %0, %6 : i4
# CHECK-NEXT: }
