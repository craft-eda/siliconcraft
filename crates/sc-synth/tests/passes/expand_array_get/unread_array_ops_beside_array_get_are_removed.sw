# RUN: word(expand_array_get)
# MUTATE: expand_array_get.keep_unread_arrays
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = input "i" : i1
  %3 = array_create %0, %1 : !array<2 x i4>
  %4 = array_get %3, %2 : i4 anchor 0
  %5 = concat %1, %0 : i8
  %6 = bitcast %5 : !array<2 x i4>
  %7 = array_create %0, %1 : !array<2 x i4>
  %8 = const 0x21 : !array<2 x i4>
  output "o" %4
}
# CHECK: sc.word 1
# CHECK-NOT: !array
# CHECK-NOT: bitcast
# CHECK-NOT: array_create
# CHECK-NOT: array_get
# CHECK: output "o"
