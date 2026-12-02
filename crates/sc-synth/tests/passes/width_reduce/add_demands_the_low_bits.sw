# RUN: word(width_reduce)
# MUTATE: facts.demand_add
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = input "c" : i4
  %3 = input "d" : i4
  %4 = add %0, %1 : i4
  %5 = add %4, %2 : i4
  %6 = add %5, %3 : i4
  %7 = extract %6, 0 : i2
  output "o" %7
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   %2 = input "c" : i4
# CHECK-NEXT:   %3 = input "d" : i4
# CHECK-NEXT:   output "o" %12
# CHECK-NEXT:   %4 = extract %0, 0 : i2
# CHECK-NEXT:   %5 = extract %1, 0 : i2
# CHECK-NEXT:   %6 = add %4, %5 : i2
# CHECK-NEXT:   %7 = extract %2, 0 : i2
# CHECK-NEXT:   %8 = add %6, %7 : i2
# CHECK-NEXT:   %9 = extract %3, 0 : i2
# CHECK-NEXT:   %10 = add %8, %9 : i2
# CHECK-NEXT:   %11 = zext %10 : i4
# CHECK-NEXT:   %12 = extract %11, 0 : i2
# CHECK-NEXT: }
