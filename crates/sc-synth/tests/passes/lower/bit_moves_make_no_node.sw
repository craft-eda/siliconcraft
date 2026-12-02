# RUN: word(lower)
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i3
  %2 = extract %0, 1 : i2
  %3 = concat %1, %0, %2 : i9
  %4 = replicate %1, 3 : i9
  %5 = zext %1 : i8
  %6 = sext %1 : i8
  output "c" %3
  output "r" %4
  output "z" %5
  output "s" %6
}
# CHECK: sc.bit 1
# CHECK-NEXT: module "top" {
# CHECK-NOT: = and
# CHECK-NOT: = xor
# CHECK:   output "c" 0 %2
# CHECK:   output "c" 2 %1
# CHECK:   output "c" 6 %5
# CHECK:   output "c" 8 %7
# CHECK:   output "r" 3 %5
# CHECK:   output "r" 8 %7
# CHECK:   output "z" 2 %7
# CHECK-NEXT:   output "z" 3 %0
# CHECK:   output "z" 7 %0
# CHECK:   output "s" 2 %7
# CHECK-NEXT:   output "s" 3 %7
# CHECK-NEXT:   output "s" 4 %7
# CHECK:   output "s" 7 %7
# CHECK-NEXT: }
