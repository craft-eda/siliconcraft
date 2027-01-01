# RUN: word(expand_booth{rows=true, min_saved_stages=0})
# MUTATE: expand_booth.neg_dropped
# MUTATE: expand_booth.two_as_one
# MUTATE: expand_booth.sign_positive
# MUTATE: expand_booth.window_shifted
# MUTATE: expand_booth.keep_old
sc.word 1
module "top" {
  %0 = input "a" : i8
  %1 = input "b" : i8
  %2 = zext %0 : i16
  %3 = zext %1 : i16
  %4 = mul %2, %3 : i16
  output "y" %4
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i8
# CHECK-NEXT:   %1 = input "b" : i8
# CHECK-NEXT:   output "y" %70
# CHECK-NEXT:   %2 = extract %1, 0 : i1
# CHECK-NEXT:   %3 = replicate %2, 10 : i10
# CHECK-NEXT:   %4 = zext %0 : i10
# CHECK-NEXT:   %5 = and %3, %4 : i10
# CHECK-NOT: mul
# CHECK:   %70 = macc add %16 sext, add %6 zext, add %34 sext shl 2, add %21 zext shl 2, add %51 sext shl 4, add %39 zext shl 4, add %68 sext shl 6, add %56 zext shl 6, add %69 sext shl 8 : i16
# CHECK-NOT: mul
