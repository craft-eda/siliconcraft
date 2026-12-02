# RUN: word(width_reduce)
# MUTATE: facts.order_known
sc.word 1
module "top" {
  %0 = input "a" : i2
  %1 = zext %0 : i4
  %2 = const 0x3 : i4
  %3 = icmp ult %1, %2 : i1
  output "o" %3
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i2
# CHECK-NEXT:   output "o" %3
# CHECK-NEXT:   %1 = const 0x3 : i2
# CHECK-NEXT:   %2 = icmp eq %0, %1 : i1
# CHECK-NEXT:   %3 = not %2 : i1
# CHECK-NEXT: }
