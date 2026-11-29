# RUN: word(width_reduce)
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = const 0x8 : i4
  %3 = or %0, %2 : i4
  %4 = icmp ult %3, %1 : i1
  %5 = icmp ult %0, %1 : i1
  output "o0" %4
  output "o1" %5
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   %2 = const 0x8 : i4
# CHECK-NEXT:   %3 = or %0, %2 : i4
# CHECK-NEXT:   %4 = icmp ult %3, %1 : i1
# CHECK-NEXT:   %5 = icmp ult %0, %1 : i1
# CHECK-NEXT:   output "o0" %4
# CHECK-NEXT:   output "o1" %5
# CHECK-NEXT: }
