# RUN: word(width_reduce)
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = const 0xf : i4
  %3 = and %0, %2 : i4
  %4 = divu %3, %1 : i4
  output "y" %4
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   %2 = const 0xf : i4
# CHECK-NEXT:   %3 = and %0, %2 : i4
# CHECK-NEXT:   %4 = divu %3, %1 : i4
# CHECK-NEXT:   output "y" %4
# CHECK-NEXT: }
