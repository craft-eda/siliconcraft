# RUN: word(width_reduce)
# MUTATE: facts.concat_known
sc.word 1
module "top" {
  %0 = const 0x2 : i2
  %1 = const 0x1 : i2
  %2 = concat %0, %1 : i4
  output "o" %2
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   output "o" %0
# CHECK-NEXT:   %0 = const 0x9 : i4
# CHECK-NEXT: }
