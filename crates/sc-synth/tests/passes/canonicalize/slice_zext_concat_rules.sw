# RUN: word(canonicalize)
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = slice %0, 1 : i3
  %3 = slice %2, 1 : i2
  %4 = concat %0, %1 : i8
  %5 = slice %4, 4 : i4
  %6 = zext %0 : i8
  %7 = slice %6, 0 : i4
  %8 = slice %6, 5 : i2
  %9 = sext %0 : i8
  %10 = slice %9, 2 : i2
  %11 = zext %0 : i6
  %12 = zext %11 : i8
  %13 = slice %0, 0 : i4
  output "o0" %3
  output "o1" %5
  output "o2" %7
  output "o3" %8
  output "o4" %10
  output "o5" %12
  output "o6" %13
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   output "o0" %3
# CHECK-NEXT:   output "o1" %0
# CHECK-NEXT:   output "o2" %0
# CHECK-NEXT:   output "o3" %4
# CHECK-NEXT:   output "o4" %3
# CHECK-NEXT:   output "o5" %2
# CHECK-NEXT:   output "o6" %0
# CHECK-NEXT:   %2 = zext %0 : i8
# CHECK-NEXT:   %3 = slice %0, 2 : i2
# CHECK-NEXT:   %4 = const 0x0 : i2
# CHECK-NEXT: }
