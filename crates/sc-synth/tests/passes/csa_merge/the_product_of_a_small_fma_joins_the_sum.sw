# RUN: word(csa_merge)
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = input "c" : i10
  %3 = input "ci" : i1
  %4 = zext %0 : i8
  %5 = zext %1 : i8
  %6 = mul %4, %5 : i8
  %7 = zext %6 : i10
  %8 = const 0x2 : i10
  %9 = shl %7, %8 : i10
  %10 = add %9, %2 : i10
  %11 = zext %3 : i10
  %12 = add %10, %11 : i10
  output "y" %12
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   %2 = input "c" : i10
# CHECK-NEXT:   %3 = input "ci" : i1
# CHECK-NEXT:   %4 = const 0x2 : i10
# CHECK-NEXT:   %5 = macc add %0 mul %1 zext shl 2, add %2, add %3 zext : i10
# CHECK-NEXT:   output "y" %5
# CHECK-NEXT: }
