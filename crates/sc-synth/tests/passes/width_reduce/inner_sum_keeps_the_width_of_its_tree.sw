# RUN: word(width_reduce)
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = extract %0, 0 : i2
  %3 = extract %1, 0 : i2
  %4 = zext %2 : i4
  %5 = zext %3 : i4
  %6 = add %4, %5 : i4
  %7 = add %6, %1 : i4
  output "o0" %7
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   %2 = extract %0, 0 : i2
# CHECK-NEXT:   %3 = extract %1, 0 : i2
# CHECK-NEXT:   %4 = zext %2 : i4
# CHECK-NEXT:   %5 = zext %3 : i4
# CHECK-NEXT:   %6 = add %4, %5 : i4
# CHECK-NEXT:   %7 = add %6, %1 : i4
# CHECK-NEXT:   output "o0" %7
# CHECK-NEXT: }
