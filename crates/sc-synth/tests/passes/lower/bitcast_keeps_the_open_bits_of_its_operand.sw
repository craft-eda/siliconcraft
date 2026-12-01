# RUN: word(lower)
# MUTATE: lower.bitcast_closes_open_bits
sc.word 1
module "top" {
  %0 = input "s" : i1
  %1 = input "x" : i3
  %2 = dontcare : i3
  %3 = bitcast %2 : i3
  %4 = mux %0, %3, %1 : i3
  output "o" %4
}
# CHECK: sc.bit 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %1 = input "s" 0
# CHECK-NEXT:   %2 = input "x" 0
# CHECK-NEXT:   %3 = input "x" 1
# CHECK-NEXT:   %4 = input "x" 2
# CHECK-NEXT:   output "o" 0 %2
# CHECK-NEXT:   output "o" 1 %3
# CHECK-NEXT:   output "o" 2 %4
# CHECK-NEXT: }
