# RUN: word(refine_undef)
# MUTATE: refine_undef.zero_is_one
# MUTATE: refine_undef.drop_record
sc.word 1
module "top" {
  %0 = input "e0" : i1
  %1 = input "d0" : i4
  %2 = input "e1" : i1
  %3 = input "d1" : i4
  %4 = mux %0, %1, %3 : i4
  %5 = xor %3, %4 : i4
  %6 = replicate %2, 4 : i4
  %7 = and %6, %5 : i4
  %8 = undef : i4 anchor 0
  %9 = and %7, %8 : i4
  %10 = xor %4, %9 : i4
  output "y" %10
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "e0" : i1
# CHECK-NEXT:   %1 = input "d0" : i4
# CHECK-NEXT:   %2 = input "e1" : i1
# CHECK-NEXT:   %3 = input "d1" : i4
# CHECK-NEXT:   output "y" %10
# CHECK-NEXT:   %4 = mux %0, %1, %3 : i4
# CHECK-NEXT:   %5 = xor %3, %4 : i4
# CHECK-NEXT:   %6 = replicate %2, 4 : i4
# CHECK-NEXT:   %7 = and %6, %5 : i4
# CHECK-NEXT:   %8 = const 0x0 : i4
# CHECK-NEXT:   %9 = and %7, %8 : i4
# CHECK-NEXT:   %10 = xor %4, %9 : i4
# CHECK-NEXT: }
# CHECK-NEXT: // undef: top anchor 0 = const 0x0 : i4
