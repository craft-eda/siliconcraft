# RUN: word(lower)
sc.word 1
module "top" {
  %0 = input "a" : i1
  %1 = const 0x0 : i1
  %2 = const 0x1 : i1
  %3 = not %0 : i1
  %4 = and %0, %1 : i1
  %5 = and %0, %2 : i1
  %6 = and %0, %0 : i1
  %7 = and %0, %3 : i1
  %8 = xor %0, %0 : i1
  %9 = xor %0, %3 : i1
  %10 = xor %0, %2 : i1
  output "o0" %4
  output "o1" %5
  output "o2" %6
  output "o3" %7
  output "o4" %8
  output "o5" %9
  output "o6" %10
}
# CHECK: sc.bit 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %1 = input "a" 0
# CHECK-NEXT:   output "o0" 0 %0
# CHECK-NEXT:   output "o1" 0 %1
# CHECK-NEXT:   output "o2" 0 %1
# CHECK-NEXT:   output "o3" 0 %0
# CHECK-NEXT:   output "o4" 0 %0
# CHECK-NEXT:   output "o5" 0 ~%0
# CHECK-NEXT:   output "o6" 0 ~%1
# CHECK-NEXT: }
