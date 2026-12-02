# RUN: word(width_reduce)
# MUTATE: facts.add_known
sc.word 1
module "top" {
  %0 = const 0x5 : i4
  %1 = const 0x3 : i4
  %2 = add %0, %1 : i4
  output "o" %2
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   output "o" %0
# CHECK-NEXT:   %0 = const 0x8 : i4
# CHECK-NEXT: }
