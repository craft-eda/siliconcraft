# RUN: word(width_reduce)
# MUTATE: facts.and_known
sc.word 1
module "top" {
  %0 = const 0x5 : i4
  %1 = input "a" : i2
  %2 = zext %1 : i4
  %3 = and %0, %2 : i4
  %4 = extract %3, 0 : i1
  output "o" %4
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = const 0x5 : i4
# CHECK-NEXT:   %1 = input "a" : i2
# CHECK-NEXT:   %2 = zext %1 : i4
# CHECK-NEXT:   %3 = and %0, %2 : i4
# CHECK-NEXT:   %4 = extract %3, 0 : i1
# CHECK-NEXT:   output "o" %4
# CHECK-NEXT: }
