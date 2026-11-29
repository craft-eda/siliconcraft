# RUN: word(width_reduce)
# MUTATE: facts.or_known
sc.word 1
module "top" {
  %0 = input "b" : i4
  %1 = const 0x8 : i4
  %2 = or %0, %1 : i4
  %3 = const 0x1 : i4
  %4 = and %2, %3 : i4
  %5 = and %2, %1 : i4
  output "o0" %4
  output "o1" %5
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "b" : i4
# CHECK-NEXT:   output "o0" %4
# CHECK-NEXT:   output "o1" %5
# CHECK-NEXT:   %1 = const 0x8 : i4
# CHECK-NEXT:   %2 = or %0, %1 : i4
# CHECK-NEXT:   %3 = const 0x1 : i4
# CHECK-NEXT:   %4 = and %2, %3 : i4
# CHECK-NEXT:   %5 = const 0x8 : i4
# CHECK-NEXT: }
