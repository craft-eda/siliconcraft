# RUN: word(canonicalize)
# MUTATE: fold.borrow_low
sc.word 1
module "top" {
  %0 = input "a" : i3
  %1 = input "b" : i3
  %2 = sub %0, %1 : i3
  %3 = icmp ult %0, %1 : i1
  output "o0" %2
  output "o1" %3
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i3
# CHECK-NEXT:   %1 = input "b" : i3
# CHECK-NEXT:   output "o0" %5
# CHECK-NEXT:   output "o1" %6
# CHECK-NEXT:   %2 = zext %0 : i4
# CHECK-NEXT:   %3 = zext %1 : i4
# CHECK-NEXT:   %4 = sub %2, %3 : i4
# CHECK-NEXT:   %5 = extract %4, 0 : i3
# CHECK-NEXT:   %6 = extract %4, 3 : i1
# CHECK-NEXT: }
