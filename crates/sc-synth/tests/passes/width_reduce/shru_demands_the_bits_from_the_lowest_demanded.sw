# RUN: word(width_reduce)
# MUTATE: facts.demand_shr
sc.word 1
module "top" {
  %0 = input "h" : i3
  %1 = input "a" : i4
  %2 = input "b" : i4
  %3 = add %1, %2 : i4
  %4 = extract %3, 0 : i1
  %5 = concat %0, %4 : i4
  %6 = input "n" : i4
  %7 = shru %5, %6 : i4
  %8 = extract %7, 0 : i2
  output "o" %8
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "h" : i3
# CHECK-NEXT:   %1 = input "a" : i4
# CHECK-NEXT:   %2 = input "b" : i4
# CHECK-NEXT:   %3 = input "n" : i4
# CHECK-NEXT:   output "o" %11
# CHECK-NEXT:   %4 = extract %1, 0 : i1
# CHECK-NEXT:   %5 = extract %2, 0 : i1
# CHECK-NEXT:   %6 = add %4, %5 : i1
# CHECK-NEXT:   %7 = zext %6 : i4
# CHECK-NEXT:   %8 = extract %7, 0 : i1
# CHECK-NEXT:   %9 = concat %0, %8 : i4
# CHECK-NEXT:   %10 = shru %9, %3 : i4
# CHECK-NEXT:   %11 = extract %10, 0 : i2
# CHECK-NEXT: }
