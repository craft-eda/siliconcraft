# RUN: word(expand_shiftx)
# MUTATE: expand_shiftx.wrong_offset
sc.word 1
module "top" {
  %0 = input "a" : i16
  %1 = input "x" : i2
  %2 = zext %1 : i6
  %3 = const 0x4 : i6
  %4 = mul %2, %3 : i6
  %5 = const 0x2 : i6
  %6 = add %4, %5 : i6
  %7 = shiftx %0, %6 : i2 anchor 0
  output "o" %7
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i16
# CHECK-NEXT:   %1 = input "x" : i2
# CHECK-NEXT:   output "o" %10
# CHECK-NEXT:   %2 = extract %1, 1 : i1
# CHECK-NEXT:   %3 = extract %1, 0 : i1
# CHECK-NEXT:   %4 = extract %0, 14 : i2
# CHECK-NEXT:   %5 = extract %0, 10 : i2
# CHECK-NEXT:   %6 = mux %3, %4, %5 : i2
# CHECK-NEXT:   %7 = extract %0, 6 : i2
# CHECK-NEXT:   %8 = extract %0, 2 : i2
# CHECK-NEXT:   %9 = mux %3, %7, %8 : i2
# CHECK-NEXT:   %10 = mux %2, %6, %9 : i2
# CHECK-NEXT: }
