# RUN: word(width_reduce)
# MUTATE: facts.not_known
sc.word 1
module "top" {
  %0 = const 0x5 : i4
  %1 = not %0 : i4
  output "o" %1
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   output "o" %0
# CHECK-NEXT:   %0 = const 0xa : i4
# CHECK-NEXT: }
