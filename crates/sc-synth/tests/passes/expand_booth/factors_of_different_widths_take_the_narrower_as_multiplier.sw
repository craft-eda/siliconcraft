# RUN: word(expand_booth{rows=true})
# MUTATE: expand_booth.two_as_one
# MUTATE: expand_booth.keep_old
sc.word 1
module "top" {
  %0 = input "a" : i6
  %1 = input "b" : i11
  %2 = macc add %0 mul %1 zext : i17
  output "y" %2
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i6
# CHECK-NEXT:   %1 = input "b" : i11
# CHECK-NEXT:   output "y" %53
# CHECK-NEXT:   %2 = extract %0, 0 : i1
# CHECK-NEXT:   %3 = replicate %2, 13 : i13
# CHECK-NEXT:   %4 = zext %1 : i13
# CHECK-NEXT:   %5 = and %3, %4 : i13
# CHECK-NOT: mul
# CHECK:   %53 = macc add %16 sext, add %6 zext, add %34 sext shl 2, add %21 zext shl 2, add %51 sext shl 4, add %39 zext shl 4, add %52 sext shl 6 : i17
# CHECK-NOT: mul
