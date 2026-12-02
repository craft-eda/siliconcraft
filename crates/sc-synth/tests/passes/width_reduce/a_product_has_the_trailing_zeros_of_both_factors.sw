# RUN: word(width_reduce)
# MUTATE: facts.mul_trailing
sc.word 1
module "top" {
  %0 = input "a" : i2
  %1 = input "b" : i2
  %2 = const 0x0 : i1
  %3 = concat %0, %2 : i3
  %4 = concat %1, %2 : i3
  %5 = mul %3, %4 : i3
  %6 = extract %5, 0 : i2
  output "o" %6
  %7 = extract %5, 2 : i1
  output "p" %7
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i2
# CHECK-NEXT:   %1 = input "b" : i2
# CHECK-NEXT:   output "o" %7
# CHECK-NEXT:   output "p" %6
# CHECK-NEXT:   %2 = const 0x0 : i1
# CHECK-NEXT:   %3 = concat %0, %2 : i3
# CHECK-NEXT:   %4 = concat %1, %2 : i3
# CHECK-NEXT:   %5 = mul %3, %4 : i3
# CHECK-NEXT:   %6 = extract %5, 2 : i1
# CHECK-NEXT:   %7 = const 0x0 : i2
# CHECK-NEXT: }
