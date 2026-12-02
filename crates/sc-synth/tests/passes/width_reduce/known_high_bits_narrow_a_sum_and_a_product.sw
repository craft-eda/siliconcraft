# RUN: word(width_reduce)
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = const 0x3 : i4
  %3 = and %0, %2 : i4
  %4 = and %1, %2 : i4
  %5 = add %3, %4 : i4
  %6 = mul %3, %4 : i4
  output "o0" %5
  output "o1" %6
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   output "o0" %9
# CHECK-NEXT:   output "o1" %5
# CHECK-NEXT:   %2 = const 0x3 : i4
# CHECK-NEXT:   %3 = and %0, %2 : i4
# CHECK-NEXT:   %4 = and %1, %2 : i4
# CHECK-NEXT:   %5 = mul %3, %4 : i4
# CHECK-NEXT:   %6 = extract %3, 0 : i3
# CHECK-NEXT:   %7 = extract %4, 0 : i3
# CHECK-NEXT:   %8 = add %6, %7 : i3
# CHECK-NEXT:   %9 = zext %8 : i4
# CHECK-NEXT: }
