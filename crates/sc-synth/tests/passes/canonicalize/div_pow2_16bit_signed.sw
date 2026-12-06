# RUN: word(canonicalize)
# MUTATE: fold.div_pow2_s_no_bias
# MUTATE: fold.div_pow2_s_off
sc.word 1
module "top" {
  %0 = input "a" : i16
  %1 = const 0x100 : i16
  %2 = divs %0, %1 : i16
  output "y" %2
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i16
# CHECK-NEXT:   output "y" %6
# CHECK-NEXT:   %1 = extract %0, 15 : i1
# CHECK-NEXT:   %2 = replicate %1, 8 : i8
# CHECK-NEXT:   %3 = zext %2 : i16
# CHECK-NEXT:   %4 = add %0, %3 : i16
# CHECK-NEXT:   %5 = extract %4, 8 : i8
# CHECK-NEXT:   %6 = sext %5 : i16
# CHECK-NEXT: }
