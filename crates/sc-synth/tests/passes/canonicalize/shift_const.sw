# RUN: word(canonicalize)
# MUTATE: fold.shift_off
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = const 0x2 : i4
  %2 = shru %0, %1 : i4
  output "y" %2
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   output "y" %3
# CHECK-NEXT:   %1 = extract %0, 2 : i2
# CHECK-NEXT:   %2 = const 0x0 : i2
# CHECK-NEXT:   %3 = concat %2, %1 : i4
# CHECK-NEXT: }
