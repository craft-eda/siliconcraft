# RUN: word(width_reduce)
# MUTATE: facts.demand_concat
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = add %0, %1 : i4
  %3 = input "y" : i4
  %4 = concat %2, %3 : i8
  %5 = extract %4, 4 : i2
  output "o" %5
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   %2 = input "y" : i4
# CHECK-NEXT:   output "o" %8
# CHECK-NEXT:   %3 = extract %0, 0 : i2
# CHECK-NEXT:   %4 = extract %1, 0 : i2
# CHECK-NEXT:   %5 = add %3, %4 : i2
# CHECK-NEXT:   %6 = zext %5 : i4
# CHECK-NEXT:   %7 = concat %6, %2 : i8
# CHECK-NEXT:   %8 = extract %7, 4 : i2
# CHECK-NEXT: }
