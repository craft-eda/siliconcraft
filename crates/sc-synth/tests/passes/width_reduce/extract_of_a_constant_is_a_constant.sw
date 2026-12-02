# RUN: word(width_reduce)
# MUTATE: facts.extract_known
sc.word 1
module "top" {
  %0 = const 0x6 : i4
  %1 = extract %0, 1 : i2
  output "o" %1
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   output "o" %0
# CHECK-NEXT:   %0 = const 0x3 : i2
# CHECK-NEXT: }
