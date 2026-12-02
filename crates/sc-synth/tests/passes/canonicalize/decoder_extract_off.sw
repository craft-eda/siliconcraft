# RUN: word(canonicalize{decoders=false})
sc.word 1
module "top" {
  %0 = input "a" : i3
  %1 = zext %0 : i8
  %2 = const 0x1 : i8
  %3 = shl %2, %1 : i8
  %4 = extract %3, 3 : i1
  output "o0" %4
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i3
# CHECK-NEXT:   %1 = zext %0 : i8
# CHECK-NEXT:   %2 = const 0x1 : i8
# CHECK-NEXT:   %3 = shl %2, %1 : i8
# CHECK-NEXT:   %4 = extract %3, 3 : i1
# CHECK-NEXT:   output "o0" %4
# CHECK-NEXT: }
