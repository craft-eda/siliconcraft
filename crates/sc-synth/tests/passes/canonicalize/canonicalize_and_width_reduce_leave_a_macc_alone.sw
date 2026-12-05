# RUN: word(canonicalize, width_reduce)
sc.word 1
module "top" {
  %0 = input "a" : i3
  %1 = input "b" : i3
  %2 = input "c" : i2
  %3 = macc add %0 shl 1, sub %1 mul %2 sext : i3
  %4 = macc add %0 shl 1, sub %1 mul %2 sext : i3
  %5 = macc add %0 shl 1, add %1 mul %2 sext : i3
  %6 = macc add %0 shl 1, sub %1 mul %2 zext : i3
  %7 = macc add %0 shl 2, sub %1 mul %2 sext : i3
  %8 = macc sub %1 mul %2 sext, add %0 shl 1 : i3
  output "o3" %3
  output "o4" %4
  output "o5" %5
  output "o6" %6
  output "o7" %7
  output "o8" %8
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i3
# CHECK-NEXT:   %1 = input "b" : i3
# CHECK-NEXT:   %2 = input "c" : i2
# CHECK-NEXT:   %3 = macc add %0 shl 1, sub %1 mul %2 sext : i3
# CHECK-NEXT:   %4 = macc add %0 shl 1, sub %1 mul %2 sext : i3
# CHECK-NEXT:   %5 = macc add %0 shl 1, add %1 mul %2 sext : i3
# CHECK-NEXT:   %6 = macc add %0 shl 1, sub %1 mul %2 zext : i3
# CHECK-NEXT:   %7 = macc add %0 shl 2, sub %1 mul %2 sext : i3
# CHECK-NEXT:   %8 = macc sub %1 mul %2 sext, add %0 shl 1 : i3
# CHECK-NEXT:   output "o3" %3
# CHECK-NEXT:   output "o4" %4
# CHECK-NEXT:   output "o5" %5
# CHECK-NEXT:   output "o6" %6
# CHECK-NEXT:   output "o7" %7
# CHECK-NEXT:   output "o8" %8
# CHECK-NEXT: }
