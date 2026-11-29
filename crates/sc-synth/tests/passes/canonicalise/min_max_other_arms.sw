# RUN: word(canonicalise)
sc.word 1
module "top" {
  %0 = input "a" : i3
  %1 = input "b" : i3
  %2 = input "c" : i3
  %3 = icmp ult %1, %0 : i1
  %4 = icmp ult %0, %1 : i1
  %5 = mux %3, %1, %2 : i3
  %6 = mux %4, %0, %2 : i3
  output "o0" %5
  output "o1" %6
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i3
# CHECK-NEXT:   %1 = input "b" : i3
# CHECK-NEXT:   %2 = input "c" : i3
# CHECK-NEXT:   %3 = icmp ult %1, %0 : i1
# CHECK-NEXT:   %4 = icmp ult %0, %1 : i1
# CHECK-NEXT:   %5 = mux %3, %1, %2 : i3
# CHECK-NEXT:   %6 = mux %4, %0, %2 : i3
# CHECK-NEXT:   output "o0" %5
# CHECK-NEXT:   output "o1" %6
# CHECK-NEXT: }
