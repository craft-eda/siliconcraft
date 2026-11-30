# RUN: word(lower)
sc.word 1
module "top" {
  %0 = input "s" : i1
  %1 = dontcare : i3
  %2 = dontcare : i3
  %3 = mux %0, %1, %2 : i3
  %4 = const 0x0 : i3
  %5 = input "a" : i3
  %6 = mux %0, %5, %4 : i3
  %7 = input "a2" : i3
  %8 = mux %0, %7, %3 : i3
  output "both" %3
  output "known" %6
  output "outer" %8
}
# CHECK: sc.bit 1
# CHECK-NEXT: module "top" {
# CHECK:   %8 = and %1, %2
# CHECK-NEXT:   %9 = and %1, %3
# CHECK-NEXT:   %10 = and %1, %4
# CHECK-NEXT:   output "both" 0 %0
# CHECK-NEXT:   output "both" 1 %0
# CHECK-NEXT:   output "both" 2 %0
# CHECK-NEXT:   output "known" 0 %8
# CHECK-NEXT:   output "known" 1 %9
# CHECK-NEXT:   output "known" 2 %10
# CHECK-NEXT:   output "outer" 0 %5
# CHECK-NEXT:   output "outer" 1 %6
# CHECK-NEXT:   output "outer" 2 %7
# CHECK-NEXT: }
