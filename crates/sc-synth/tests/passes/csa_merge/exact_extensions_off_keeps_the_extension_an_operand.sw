# RUN: word(csa_merge{exact_extensions=false})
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
  %8 = add %7, %2 : i10
  %9 = zext %3 : i10
  %10 = add %8, %9 : i10
  output "y" %10
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   %2 = input "c" : i10
# CHECK-NEXT:   %3 = input "ci" : i1
# CHECK-NEXT:   %4 = zext %0 : i8
# CHECK-NEXT:   %5 = zext %1 : i8
# CHECK-NEXT:   %6 = mul %4, %5 : i8
# CHECK-NEXT:   %7 = macc add %6 zext, add %2, add %3 zext : i10
# CHECK-NEXT:   output "y" %7
# CHECK-NEXT: }
