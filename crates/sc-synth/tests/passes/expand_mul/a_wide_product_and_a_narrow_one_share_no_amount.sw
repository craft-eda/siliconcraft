# RUN: word(expand_mul)
# MUTATE: expand_mul.wrong_shift
sc.word 1
module "top" {
  %0 = input "a" : i32
  %1 = input "b" : i7
  %2 = const 0x8 : i32
  %3 = mul %0, %2 : i32
  %4 = const 0x8 : i7
  %5 = mul %1, %4 : i7
  %6 = const 0x78 : i7
  %7 = mul %1, %6 : i7
  output "y" %3
  output "z" %5
  output "w" %7
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i32
# CHECK-NEXT:   %1 = input "b" : i7
# CHECK-NEXT:   output "y" %3
# CHECK-NEXT:   output "z" %5
# CHECK-NEXT:   output "w" %6
# CHECK-NEXT:   %2 = const 0x3 : i32
# CHECK-NEXT:   %3 = shl %0, %2 : i32
# CHECK-NEXT:   %4 = const 0x3 : i7
# CHECK-NEXT:   %5 = shl %1, %4 : i7
# CHECK-NEXT:   %6 = neg %5 : i7
# CHECK-NEXT: }
