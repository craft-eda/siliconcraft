# RUN: word(width_reduce)
# MUTATE: facts.reduce_known
sc.word 1
module "top" {
  %0 = const 0x6 : i4
  %1 = and_r %0 : i1
  output "o" %1
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   output "o" %0
# CHECK-NEXT:   %0 = const 0x0 : i1
# CHECK-NEXT: }
