# RUN: word(width_reduce)
# MUTATE: width_reduce.shift_amount
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = const 0x3 : i4
  %3 = and %1, %2 : i4
  %4 = shru %0, %3 : i4
  %5 = shrs %0, %3 : i4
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
# CHECK-NEXT:   %3 = and %1, %2 : i4
# CHECK-NEXT:   %4 = extract %3, 0 : i2
# CHECK-NEXT:   %5 = zext %4 : i4
# CHECK-NEXT:   %6 = shru %0, %5 : i4
# CHECK-NEXT:   %7 = shrs %0, %5 : i4
# CHECK-NEXT: }
