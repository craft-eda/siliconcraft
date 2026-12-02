# RUN: word(width_reduce)
# MUTATE: facts.sub_range
sc.word 1
module "top" {
  %0 = const 0x7 : i4
  %1 = input "a" : i2
  %2 = zext %1 : i4
  %3 = sub %0, %2 : i4
  %4 = const 0x4 : i4
  %5 = icmp ult %3, %4 : i1
  output "o" %5
  %6 = const 0x6 : i4
  %7 = icmp ugt %3, %6 : i1
  output "p" %7
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i2
# CHECK-NEXT:   output "o" %5
# CHECK-NEXT:   output "p" %8
# CHECK-NEXT:   %1 = zext %0 : i4
# CHECK-NEXT:   %2 = const 0x7 : i3
# CHECK-NEXT:   %3 = extract %1, 0 : i3
# CHECK-NEXT:   %4 = sub %2, %3 : i3
# CHECK-NEXT:   %5 = const 0x0 : i1
# CHECK-NEXT:   %6 = extract %4, 0 : i2
# CHECK-NEXT:   %7 = const 0x2 : i2
# CHECK-NEXT:   %8 = icmp ult %7, %6 : i1
# CHECK-NEXT: }
