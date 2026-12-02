# RUN: word(width_reduce)
# MUTATE: width_reduce.div_dividend
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = const 0x3 : i4
  %3 = and %0, %2 : i4
  %4 = divu %3, %1 : i4
  %5 = modu %3, %1 : i4
  output "o0" %4
  output "o1" %5
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   output "o0" %6
# CHECK-NEXT:   output "o1" %7
# CHECK-NEXT:   %2 = const 0x3 : i4
# CHECK-NEXT:   %3 = and %0, %2 : i4
# CHECK-NEXT:   %4 = extract %3, 0 : i2
# CHECK-NEXT:   %5 = zext %4 : i4
# CHECK-NEXT:   %6 = divu %5, %1 : i4
# CHECK-NEXT:   %7 = modu %5, %1 : i4
# CHECK-NEXT: }
