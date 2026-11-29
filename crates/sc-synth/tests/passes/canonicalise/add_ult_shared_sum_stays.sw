# RUN: word(canonicalise)
sc.word 1
module "top" {
  %0 = input "a" : i3
  %1 = input "b" : i3
  %2 = input "c" : i4
  %3 = zext %0 : i4
  %4 = zext %1 : i4
  %5 = add %3, %4 : i4
  %6 = icmp ult %5, %2 : i1
  output "o0" %5
  output "o1" %6
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i3
# CHECK-NEXT:   %1 = input "b" : i3
# CHECK-NEXT:   %2 = input "c" : i4
# CHECK-NEXT:   %3 = zext %0 : i4
# CHECK-NEXT:   %4 = zext %1 : i4
# CHECK-NEXT:   %5 = add %3, %4 : i4
# CHECK-NEXT:   %6 = icmp ult %5, %2 : i1
# CHECK-NEXT:   output "o0" %5
# CHECK-NEXT:   output "o1" %6
# CHECK-NEXT: }
