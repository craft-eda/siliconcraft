# RUN: word(width_reduce)
# MUTATE: facts.add_range
sc.word 1
module "top" {
  %0 = input "a" : i2
  %1 = zext %0 : i4
  %2 = input "b" : i2
  %3 = zext %2 : i4
  %4 = add %1, %3 : i4
  %5 = const 0x5 : i4
  %6 = icmp ugt %4, %5 : i1
  output "o" %6
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i2
# CHECK-NEXT:   %1 = input "b" : i2
# CHECK-NEXT:   output "o" %8
# CHECK-NEXT:   %2 = zext %0 : i4
# CHECK-NEXT:   %3 = zext %1 : i4
# CHECK-NEXT:   %4 = extract %2, 0 : i3
# CHECK-NEXT:   %5 = extract %3, 0 : i3
# CHECK-NEXT:   %6 = add %4, %5 : i3
# CHECK-NEXT:   %7 = const 0x5 : i3
# CHECK-NEXT:   %8 = icmp ult %7, %6 : i1
# CHECK-NEXT: }
