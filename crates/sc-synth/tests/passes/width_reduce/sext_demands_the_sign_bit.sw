# RUN: word(width_reduce)
# MUTATE: facts.demand_ext
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = add %0, %1 : i4
  %3 = sext %2 : i8
  %4 = extract %3, 5 : i1
  output "o" %4
  %5 = extract %2, 0 : i2
  output "p" %5
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   %2 = add %0, %1 : i4
# CHECK-NEXT:   %3 = sext %2 : i8
# CHECK-NEXT:   %4 = extract %3, 5 : i1
# CHECK-NEXT:   output "o" %4
# CHECK-NEXT:   %5 = extract %2, 0 : i2
# CHECK-NEXT:   output "p" %5
# CHECK-NEXT: }
