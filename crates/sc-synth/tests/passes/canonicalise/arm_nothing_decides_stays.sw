# RUN: word(canonicalise)
sc.word 1
module "top" {
  %0 = input "m" : i2
  %1 = input "a" : i3
  %2 = input "x" : i3
  %3 = input "y" : i3
  %4 = const 0x1 : i2
  %5 = icmp eq %0, %4 : i1
  %6 = icmp ult %1, %2 : i1
  %7 = icmp ult %1, %3 : i1
  %8 = mux %5, %6, %7 : i1
  output "o0" %8
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "m" : i2
# CHECK-NEXT:   %1 = input "a" : i3
# CHECK-NEXT:   %2 = input "x" : i3
# CHECK-NEXT:   %3 = input "y" : i3
# CHECK-NEXT:   %4 = const 0x1 : i2
# CHECK-NEXT:   %5 = icmp eq %0, %4 : i1
# CHECK-NEXT:   %6 = icmp ult %1, %2 : i1
# CHECK-NEXT:   %7 = icmp ult %1, %3 : i1
# CHECK-NEXT:   %8 = mux %5, %6, %7 : i1
# CHECK-NEXT:   output "o0" %8
# CHECK-NEXT: }
