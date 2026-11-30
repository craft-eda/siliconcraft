# RUN: word(lower)
sc.word 1
module "top" {
  %0 = input "a" : i1
  %1 = input "b" : i1
  %2 = not %0 : i1
  %3 = and %0, %1 : i1
  %4 = and %1, %0 : i1
  %5 = xor %0, %1 : i1
  %6 = xor %1, %0 : i1
  %7 = xor %2, %1 : i1
  %8 = or %0, %1 : i1
  %9 = and %2, %1 : i1
  output "x" %3
  output "y" %4
  output "p" %5
  output "q" %6
  output "r" %7
  output "o" %8
  output "z" %9
}
# CHECK: sc.bit 1
# CHECK-NEXT: module "top" {
# CHECK:   %3 = and %1, %2
# CHECK-NEXT:   %4 = xor %1, %2
# CHECK-NEXT:   %5 = and ~%1, ~%2
# CHECK-NEXT:   %6 = and ~%1, %2
# CHECK-NEXT:   output "x" 0 %3
# CHECK-NEXT:   output "y" 0 %3
# CHECK-NEXT:   output "p" 0 %4
# CHECK-NEXT:   output "q" 0 %4
# CHECK-NEXT:   output "r" 0 ~%4
# CHECK-NEXT:   output "o" 0 ~%5
# CHECK-NEXT:   output "z" 0 %6
# CHECK-NEXT: }
