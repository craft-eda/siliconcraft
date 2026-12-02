# RUN: word(width_reduce)
# MUTATE: facts.demand_and
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = add %0, %1 : i4
  %3 = const 0x3 : i4
  %4 = and %2, %3 : i4
  output "o" %4
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   output "o" %7
# CHECK-NEXT:   %2 = const 0x3 : i4
# CHECK-NEXT:   %3 = extract %0, 0 : i2
# CHECK-NEXT:   %4 = extract %1, 0 : i2
# CHECK-NEXT:   %5 = add %3, %4 : i2
# CHECK-NEXT:   %6 = zext %5 : i4
# CHECK-NEXT:   %7 = and %6, %2 : i4
# CHECK-NEXT: }
