# RUN: word(expand_shiftx, canonicalize{undef=false})
sc.word 1
module "top" {
  %0 = input "a" : i8
  %1 = const 0x6 : i4
  %2 = shiftx %0, %1 : i4 anchor 0
  output "o" %2
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i8
# CHECK-NEXT:   output "o" %4
# CHECK-NEXT:   %1 = undef : i4 anchor 0 pad 0
# CHECK-NEXT:   %2 = extract %1, 0 : i2
# CHECK-NEXT:   %3 = extract %0, 6 : i2
# CHECK-NEXT:   %4 = concat %2, %3 : i4
# CHECK-NEXT: }
