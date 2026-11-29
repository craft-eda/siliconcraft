# RUN: word(canonicalize)
sc.word 1
dp_region #0 "sub"
module "top" {
  %0 = input "a" : i3
  %1 = input "b" : i3
  %2 = sub %0, %1 : i3 #0
  %3 = icmp ult %0, %1 : i1
  output "o0" %2
  output "o1" %3
}
# CHECK: sc.word 1
# CHECK-NEXT: dp_region #0 "sub"
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i3
# CHECK-NEXT:   %1 = input "b" : i3
# CHECK-NEXT:   %2 = sub %0, %1 : i3 #0
# CHECK-NEXT:   %3 = icmp ult %0, %1 : i1
# CHECK-NEXT:   output "o0" %2
# CHECK-NEXT:   output "o1" %3
# CHECK-NEXT: }
