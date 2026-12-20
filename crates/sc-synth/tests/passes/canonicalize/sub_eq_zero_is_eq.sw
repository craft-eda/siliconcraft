# RUN: word(canonicalize)
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = const 0x0 : i4
  %3 = sub %0, %1 : i4
  %4 = icmp eq %3, %2 : i1
  output "o0" %4
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   output "o0" %2
# CHECK-NEXT:   %2 = icmp eq %0, %1 : i1
# CHECK-NEXT: }
