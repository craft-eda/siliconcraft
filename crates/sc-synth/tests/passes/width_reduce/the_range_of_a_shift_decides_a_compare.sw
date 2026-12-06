# RUN: word(width_reduce)
# MUTATE: facts.shift_range
sc.word 1
module "top" {
  %0 = input "a" : i2
  %1 = zext %0 : i8
  %2 = input "b" : i2
  %3 = zext %2 : i8
  %4 = shl %1, %3 : i8
  %5 = const 0x5 : i8
  %6 = icmp ugt %4, %5 : i1
  output "o" %6
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i2
# CHECK-NEXT:   %1 = input "b" : i2
# CHECK-NEXT:   output "o" %6
# CHECK-NEXT:   %2 = zext %0 : i5
# CHECK-NEXT:   %3 = zext %1 : i5
# CHECK-NEXT:   %4 = shl %2, %3 : i5
# CHECK-NEXT:   %5 = const 0x5 : i5
# CHECK-NEXT:   %6 = icmp ult %5, %4 : i1
# CHECK-NEXT: }
