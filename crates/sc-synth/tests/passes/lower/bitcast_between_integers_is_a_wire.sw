# RUN: word(lower)
# MUTATE: lower.bitcast_swaps_low_bits
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = bitcast %0 : i4
  %2 = not %1 : i4
  output "c" %1
  output "n" %2
}
# CHECK: sc.bit 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %1 = input "a" 0
# CHECK-NEXT:   %2 = input "a" 1
# CHECK-NEXT:   %3 = input "a" 2
# CHECK-NEXT:   %4 = input "a" 3
# CHECK-NEXT:   output "c" 0 %1
# CHECK-NEXT:   output "c" 1 %2
# CHECK-NEXT:   output "c" 2 %3
# CHECK-NEXT:   output "c" 3 %4
# CHECK-NEXT:   output "n" 0 ~%1
# CHECK-NEXT:   output "n" 1 ~%2
# CHECK-NEXT:   output "n" 2 ~%3
# CHECK-NEXT:   output "n" 3 ~%4
# CHECK-NEXT: }
