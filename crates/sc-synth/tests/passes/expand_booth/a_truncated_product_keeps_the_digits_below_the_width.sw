# RUN: word(expand_booth{rows=true})
# MUTATE: expand_booth.window_shifted
# MUTATE: expand_booth.drop_tag
sc.word 1
dp_region #0 "p"
module "top" {
  %0 = input "a" : i8
  %1 = input "b" : i8
  %2 = mul %0, %1 : i8 #0
  output "y" %2
}
# CHECK: sc.word 1
# CHECK-NEXT: dp_region #0 "p"
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i8
# CHECK-NEXT:   %1 = input "b" : i8
# CHECK-NEXT:   output "y" %68
# CHECK-NEXT:   %2 = extract %1, 0 : i1 #0
# CHECK-NEXT:   %3 = replicate %2, 8 : i8 #0
# CHECK-NEXT:   %4 = and %3, %0 : i8 #0
# CHECK-NOT: mul
# CHECK:   %68 = macc add %15, add %5 zext, add %33 shl 2, add %20 zext shl 2, add %50 shl 4, add %38 zext shl 4, add %67 shl 6, add %55 zext shl 6 : i8 #0
# CHECK-NOT: mul
