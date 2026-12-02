# RUN: word(width_reduce)
# MUTATE: facts.demand_shl
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = input "c" : i4
  %3 = add %1, %2 : i4
  %4 = shl %0, %3 : i4
  %5 = extract %4, 0 : i2
  output "o" %5
  %6 = extract %3, 0 : i1
  output "p" %6
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   %2 = input "c" : i4
# CHECK-NEXT:   output "o" %12
# CHECK-NEXT:   output "p" %13
# CHECK-NEXT:   %3 = add %1, %2 : i4
# CHECK-NEXT:   %4 = extract %0, 0 : i2
# CHECK-NEXT:   %5 = extract %3, 0 : i2
# CHECK-NEXT:   %6 = extract %3, 2 : i2
# CHECK-NEXT:   %7 = or_r %6 : i1
# CHECK-NEXT:   %8 = replicate %7, 2 : i2
# CHECK-NEXT:   %9 = or %5, %8 : i2
# CHECK-NEXT:   %10 = shl %4, %9 : i2
# CHECK-NEXT:   %11 = zext %10 : i4
# CHECK-NEXT:   %12 = extract %11, 0 : i2
# CHECK-NEXT:   %13 = extract %3, 0 : i1
# CHECK-NEXT: }
