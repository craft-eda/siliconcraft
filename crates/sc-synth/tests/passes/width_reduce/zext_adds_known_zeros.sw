# RUN: word(width_reduce)
# MUTATE: facts.zext_known
sc.word 1
module "top" {
  %0 = input "a" : i2
  %1 = zext %0 : i4
  %2 = extract %1, 3 : i1
  output "o" %2
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i2
# CHECK-NEXT:   output "o" %1
# CHECK-NEXT:   %1 = const 0x0 : i1
# CHECK-NEXT: }
