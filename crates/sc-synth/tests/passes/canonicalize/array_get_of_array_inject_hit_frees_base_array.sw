# RUN: word(canonicalize)
# MUTATE: fold.array_get_hit_skips_base
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = input "v" : i4
  %3 = const 0x0 : i1
  %4 = array_create %0, %1 : !array<2 x i4>
  %5 = array_inject %4, %3, %2 : !array<2 x i4>
  %6 = array_get %5, %3 : i4
  %7 = concat %1, %0 : i8
  %8 = bitcast %7 : !array<2 x i4>
  %9 = array_inject %8, %3, %2 : !array<2 x i4>
  %10 = array_get %9, %3 : i4
  %11 = const 0x21 : !array<2 x i4>
  %12 = array_inject %11, %3, %2 : !array<2 x i4>
  %13 = array_get %12, %3 : i4
  output "o0" %6
  output "o1" %10
  output "o2" %13
}
# CHECK: sc.word 1
# CHECK-NOT: !array
# CHECK-NOT: array_create
# CHECK-NOT: array_inject
# CHECK-NOT: array_get
# CHECK-NOT: bitcast
# CHECK: output "o0" %2
# CHECK-NEXT: output "o1" %2
# CHECK-NEXT: output "o2" %2
