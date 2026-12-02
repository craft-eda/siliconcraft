# RUN: word(resource_share)
# MUTATE: resource_share.onehot_arm_bit_zero
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = input "c" : i4
  %3 = input "d" : i4
  %4 = input "s" : i1
  %5 = not %4 : i1
  %6 = concat %5, %4 : i2
  %7 = add %0, %1 : i4
  %8 = add %2, %3 : i4
  %9 = onehot_mux %6, %7, %8 : i4
  output "o" %9
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   %2 = input "c" : i4
# CHECK-NEXT:   %3 = input "d" : i4
# CHECK-NEXT:   %4 = input "s" : i1
# CHECK-NEXT:   output "o" %11
# CHECK-NEXT:   %5 = not %4 : i1
# CHECK-NEXT:   %6 = concat %5, %4 : i2
# CHECK-NEXT:   %7 = extract %6, 0 : i1
# CHECK-NEXT:   %8 = mux %7, %0, %2 : i4
# CHECK-NEXT:   %9 = mux %7, %1, %3 : i4
# CHECK-NEXT:   %10 = add %8, %9 : i4
# CHECK-NEXT:   %11 = onehot_mux %6, %10, %10 : i4
# CHECK-NEXT: }
