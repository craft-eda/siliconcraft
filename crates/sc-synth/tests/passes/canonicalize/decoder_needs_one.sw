# RUN: word(canonicalize)
# MUTATE: fold.decoder_any_base
sc.word 1
module "top" {
  %0 = input "a" : i3
  %1 = zext %0 : i8
  %2 = const 0x2 : i8
  %3 = shl %2, %1 : i8
  %4 = const 0x1 : i8
  %5 = shl %4, %1 : i8
  %6 = extract %3, 3 : i1
  %7 = extract %5, 2 : i2
  output "o0" %6
  output "o1" %7
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i3
# CHECK-NEXT:   %1 = zext %0 : i8
# CHECK-NEXT:   %2 = const 0x2 : i8
# CHECK-NEXT:   %3 = shl %2, %1 : i8
# CHECK-NEXT:   %4 = const 0x1 : i8
# CHECK-NEXT:   %5 = shl %4, %1 : i8
# CHECK-NEXT:   %6 = extract %3, 3 : i1
# CHECK-NEXT:   %7 = extract %5, 2 : i2
# CHECK-NEXT:   output "o0" %6
# CHECK-NEXT:   output "o1" %7
# CHECK-NEXT: }
