# RUN: word(width_reduce)
# MUTATE: facts.shru_known
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = const 0x1 : i4
  %2 = shru %0, %1 : i4
  %3 = extract %2, 3 : i1
  output "o" %3
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   output "o" %1
# CHECK-NEXT:   %1 = const 0x0 : i1
# CHECK-NEXT: }
