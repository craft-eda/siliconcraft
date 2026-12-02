# RUN: word(width_reduce)
# MUTATE: facts.undef_free
sc.word 1
module "top" {
  %0 = undef : i2
  %1 = const 0x0 : i2
  %2 = or %0, %1 : i2
  output "o" %2
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = undef : i2
# CHECK-NEXT:   %1 = const 0x0 : i2
# CHECK-NEXT:   %2 = or %0, %1 : i2
# CHECK-NEXT:   output "o" %2
# CHECK-NEXT: }
