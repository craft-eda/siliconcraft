# RUN: word(canonicalize)
# MUTATE: fold.div_pow2_s_no_bias
sc.word 1
module "top" {
  %0 = input "a" : i3
  %1 = const 0x2 : i3
  %2 = divs %0, %1 : i3
  output "y" %2
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i3
# CHECK-NEXT:   output "y" %5
# CHECK-NEXT:   %1 = extract %0, 2 : i1
# CHECK-NEXT:   %2 = zext %1 : i3
# CHECK-NEXT:   %3 = add %0, %2 : i3
# CHECK-NEXT:   %4 = extract %3, 1 : i2
# CHECK-NEXT:   %5 = sext %4 : i3
# CHECK-NEXT: }
