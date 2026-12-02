# RUN: word(width_reduce)
# MUTATE: facts.onehot_full
sc.word 1
module "top" {
  %0 = input "t" : i2
  %1 = const 0x1 : i2
  %2 = const 0x1 : i2
  %3 = onehot_mux %0, %1, %2 : i2
  output "o" %3
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "t" : i2
# CHECK-NEXT:   %1 = const 0x1 : i2
# CHECK-NEXT:   %2 = const 0x1 : i2
# CHECK-NEXT:   %3 = onehot_mux %0, %1, %2 : i2
# CHECK-NEXT:   output "o" %3
# CHECK-NEXT: }
