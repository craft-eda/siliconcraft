# RUN: word(width_reduce)
# MUTATE: facts.demand_mux
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = add %0, %1 : i4
  %3 = extract %2, 0 : i1
  %4 = input "p" : i4
  %5 = input "q" : i4
  %6 = mux %3, %4, %5 : i4
  output "o" %6
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   %2 = input "p" : i4
# CHECK-NEXT:   %3 = input "q" : i4
# CHECK-NEXT:   output "o" %9
# CHECK-NEXT:   %4 = extract %0, 0 : i1
# CHECK-NEXT:   %5 = extract %1, 0 : i1
# CHECK-NEXT:   %6 = add %4, %5 : i1
# CHECK-NEXT:   %7 = zext %6 : i4
# CHECK-NEXT:   %8 = extract %7, 0 : i1
# CHECK-NEXT:   %9 = mux %8, %2, %3 : i4
# CHECK-NEXT: }
