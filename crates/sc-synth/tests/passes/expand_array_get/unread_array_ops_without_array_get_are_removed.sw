# RUN: word(expand_array_get)
# MUTATE: expand_array_get.keep_unread_arrays
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = undef : i4
  %2 = concat %0, %1 : i8
  %3 = bitcast %2 : !array<2 x i4>
  %4 = undef : i4
  %5 = array_create %0, %4 : !array<2 x i4>
  %6 = const 0x21 : !array<2 x i4>
  output "o" %0
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   output "o" %0
# CHECK-NEXT: }
