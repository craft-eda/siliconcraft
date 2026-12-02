# RUN: word(width_reduce)
# MUTATE: facts.demand_replicate
sc.word 1
module "top" {
  %0 = input "a" : i2
  %1 = input "b" : i2
  %2 = add %0, %1 : i2
  %3 = replicate %2, 2 : i4
  %4 = extract %3, 2 : i2
  output "o" %4
  %5 = extract %2, 0 : i1
  output "p" %5
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i2
# CHECK-NEXT:   %1 = input "b" : i2
# CHECK-NEXT:   %2 = add %0, %1 : i2
# CHECK-NEXT:   %3 = replicate %2, 2 : i4
# CHECK-NEXT:   %4 = extract %3, 2 : i2
# CHECK-NEXT:   output "o" %4
# CHECK-NEXT:   %5 = extract %2, 0 : i1
# CHECK-NEXT:   output "p" %5
# CHECK-NEXT: }
