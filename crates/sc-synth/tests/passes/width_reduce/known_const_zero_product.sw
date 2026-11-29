# RUN: word(width_reduce)
# MUTATE: width_reduce.known_const
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = const 0x0 : i4
  %3 = and %0, %2 : i4
  %4 = mul %3, %1 : i4
  %5 = const 0x1 : i4
  %6 = and %0, %5 : i4
  output "o0" %4
  output "o1" %6
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   output "o0" %4
# CHECK-NEXT:   output "o1" %3
# CHECK-NEXT:   %2 = const 0x1 : i4
# CHECK-NEXT:   %3 = and %0, %2 : i4
# CHECK-NEXT:   %4 = const 0x0 : i4
# CHECK-NEXT: }
