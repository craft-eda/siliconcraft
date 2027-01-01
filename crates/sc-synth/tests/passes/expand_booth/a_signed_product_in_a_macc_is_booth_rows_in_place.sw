# RUN: word(expand_booth{rows=true})
# MUTATE: expand_booth.neg_dropped
# MUTATE: expand_booth.two_as_one
# MUTATE: expand_booth.window_shifted
# MUTATE: expand_booth.keep_old
sc.word 1
module "top" {
  %0 = input "a" : i8
  %1 = input "b" : i8
  %2 = input "c" : i4
  %3 = sext %0 : i12
  %4 = sext %1 : i12
  %5 = macc add %2 zext, sub %3 mul %4 shl 2 : i12
  output "y" %5
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i8
# CHECK-NEXT:   %1 = input "b" : i8
# CHECK-NEXT:   %2 = input "c" : i4
# CHECK-NEXT:   output "y" %70
# CHECK-NEXT:   %3 = extract %1, 0 : i1
# CHECK-NEXT:   %4 = replicate %3, 10 : i10
# CHECK-NEXT:   %5 = sext %0 : i10
# CHECK-NEXT:   %6 = and %4, %5 : i10
# CHECK-NOT: mul
# CHECK:   %70 = macc add %2 zext, sub %17 sext shl 2, sub %7 zext shl 2, sub %35 sext shl 4, sub %22 zext shl 4, sub %52 sext shl 6, sub %40 zext shl 6, sub %69 sext shl 8, sub %57 zext shl 8 : i12
# CHECK-NOT: mul
