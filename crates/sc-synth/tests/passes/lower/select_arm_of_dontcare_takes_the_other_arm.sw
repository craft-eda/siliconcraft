# RUN: word(lower)
sc.word 1
module "top" {
  %0 = input "s" : i1
  %1 = input "a" : i4
  %2 = dontcare : i4
  %3 = mux %0, %1, %2 : i4
  %4 = mux %0, %2, %1 : i4
  output "f" %3
  output "r" %4
}
# CHECK: sc.bit 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %1 = input "s" 0
# CHECK-NEXT:   %2 = input "a" 0
# CHECK-NEXT:   %3 = input "a" 1
# CHECK-NEXT:   %4 = input "a" 2
# CHECK-NEXT:   %5 = input "a" 3
# CHECK-NEXT:   output "f" 0 %2
# CHECK-NEXT:   output "f" 1 %3
# CHECK-NEXT:   output "f" 2 %4
# CHECK-NEXT:   output "f" 3 %5
# CHECK-NEXT:   output "r" 0 %2
# CHECK-NEXT:   output "r" 1 %3
# CHECK-NEXT:   output "r" 2 %4
# CHECK-NEXT:   output "r" 3 %5
# CHECK-NEXT: }
