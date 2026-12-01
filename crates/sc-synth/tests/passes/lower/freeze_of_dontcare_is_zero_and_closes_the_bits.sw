# RUN: word(lower)
# MUTATE: lower.freeze_keeps_open_bits
sc.word 1
module "top" {
  %0 = input "s" : i1
  %1 = input "x" : i2
  %2 = dontcare : i2
  %3 = freeze %2 : i2
  %4 = mux %0, %3, %1 : i2
  output "z" %3
  output "o" %4
}
# CHECK: sc.bit 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %1 = input "s" 0
# CHECK-NEXT:   %2 = input "x" 0
# CHECK-NEXT:   %3 = input "x" 1
# CHECK-NEXT:   %4 = and ~%1, %2
# CHECK-NEXT:   %5 = and ~%1, %3
# CHECK-NEXT:   output "z" 0 %0
# CHECK-NEXT:   output "z" 1 %0
# CHECK-NEXT:   output "o" 0 %4
# CHECK-NEXT:   output "o" 1 %5
# CHECK-NEXT: }
