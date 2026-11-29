# RUN: word(canonicalise)
sc.word 1
module "top" {
  %0 = input "a" : i3
  %1 = input "b" : i3
  %2 = input "k" : i3
  %3 = add %0, %1 : i3
  %4 = icmp eq %3, %2 : i1
  output "o0" %4
  output "o1" %3
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i3
# CHECK-NEXT:   %1 = input "b" : i3
# CHECK-NEXT:   %2 = input "k" : i3
# CHECK-NEXT:   %3 = add %0, %1 : i3
# CHECK-NEXT:   %4 = icmp eq %3, %2 : i1
# CHECK-NEXT:   output "o0" %4
# CHECK-NEXT:   output "o1" %3
# CHECK-NEXT: }
