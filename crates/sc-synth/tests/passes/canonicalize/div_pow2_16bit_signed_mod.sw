# RUN: word(canonicalize)
# MUTATE: fold.mod_pow2_s_no_bias
# MUTATE: fold.mod_pow2_s_off
sc.word 1
module "top" {
  %0 = input "a" : i16
  %1 = const 0x400 : i16
  %2 = mods %0, %1 : i16
  output "y" %2
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i16
# CHECK-NEXT:   output "y" %8
# CHECK-NEXT:   %1 = extract %0, 15 : i1
# CHECK-NEXT:   %2 = replicate %1, 10 : i10
# CHECK-NEXT:   %3 = zext %2 : i16
# CHECK-NEXT:   %4 = add %0, %3 : i16
# CHECK-NEXT:   %5 = extract %4, 10 : i6
# CHECK-NEXT:   %6 = const 0x0 : i10
# CHECK-NEXT:   %7 = concat %5, %6 : i16
# CHECK-NEXT:   %8 = sub %0, %7 : i16
# CHECK-NEXT: }
