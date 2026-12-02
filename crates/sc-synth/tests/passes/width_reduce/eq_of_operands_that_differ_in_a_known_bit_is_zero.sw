# RUN: word(width_reduce)
# MUTATE: facts.eq_known
sc.word 1
module "top" {
  %0 = input "a" : i2
  %1 = zext %0 : i4
  %2 = const 0x1 : i4
  %3 = icmp eq %1, %2 : i1
  output "o" %3
  %4 = input "b" : i2
  %5 = zext %4 : i4
  %6 = const 0x8 : i4
  %7 = icmp eq %5, %6 : i1
  output "p" %7
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i2
# CHECK-NEXT:   output "o" %3
# CHECK-NEXT:   %1 = input "b" : i2
# CHECK-NEXT:   output "p" %4
# CHECK-NEXT:   %2 = const 0x1 : i2
# CHECK-NEXT:   %3 = icmp eq %0, %2 : i1
# CHECK-NEXT:   %4 = const 0x0 : i1
# CHECK-NEXT: }
