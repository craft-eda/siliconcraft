# RUN: word(width_reduce)
# MUTATE: facts.neg_known
sc.word 1
module "top" {
  %0 = const 0x5 : i4
  %1 = neg %0 : i4
  output "o" %1
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   output "o" %0
# CHECK-NEXT:   %0 = const 0xb : i4
# CHECK-NEXT: }
