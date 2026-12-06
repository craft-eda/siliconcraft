# RUN: word(canonicalize, csa_merge)
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = input "c" : i11
  %3 = input "ci" : i1
  %4 = zext %0 : i8
  %5 = zext %1 : i8
  %6 = mul %4, %5 : i8
  %7 = zext %6 : i12
  %8 = extract %7, 0 : i10
  %9 = const 0x2 : i10
  %10 = shl %8, %9 : i10
  %11 = zext %10 : i11
  %12 = add %11, %2 : i11
  %13 = zext %3 : i11
  %14 = add %12, %13 : i11
  output "y" %14
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   %2 = input "c" : i11
# CHECK-NEXT:   %3 = input "ci" : i1
# CHECK-NEXT:   output "y" %5
# CHECK-NEXT:   %4 = const 0x2 : i10
# CHECK-NEXT:   %5 = macc add %0 mul %1 zext shl 2, add %2, add %3 zext : i11
# CHECK-NEXT: }
