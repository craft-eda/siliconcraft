# RUN: word(canonicalise)
sc.word 1
module "top" {
  %0 = input "m" : i2
  %1 = input "a" : i3
  %2 = input "x" : i3
  %3 = input "y" : i3
  %4 = input "z" : i3
  %5 = const 0x2 : i2
  %6 = icmp eq %0, %5 : i1
  %7 = mux %6, %2, %3 : i3
  %8 = icmp ult %1, %7 : i1
  %9 = icmp ult %1, %4 : i1
  %10 = mux %6, %8, %9 : i1
  %11 = icmp ult %1, %2 : i1
  output "o0" %10
  output "o1" %11
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "m" : i2
# CHECK-NEXT:   %1 = input "a" : i3
# CHECK-NEXT:   %2 = input "x" : i3
# CHECK-NEXT:   %3 = input "y" : i3
# CHECK-NEXT:   %4 = input "z" : i3
# CHECK-NEXT:   output "o0" %9
# CHECK-NEXT:   output "o1" %8
# CHECK-NEXT:   %5 = const 0x2 : i2
# CHECK-NEXT:   %6 = icmp eq %0, %5 : i1
# CHECK-NEXT:   %7 = icmp ult %1, %4 : i1
# CHECK-NEXT:   %8 = icmp ult %1, %2 : i1
# CHECK-NEXT:   %9 = mux %6, %8, %7 : i1
# CHECK-NEXT: }
