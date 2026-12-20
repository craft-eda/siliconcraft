# RUN: word(canonicalize)
# MUTATE: fold.add_eq_no_carry_in
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = input "c" : i1
  %3 = const 0x9 : i4
  %4 = add %0, %1 : i4
  %5 = zext %2 : i4
  %6 = add %4, %5 : i4
  %7 = icmp eq %6, %3 : i1
  output "o0" %7
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   %2 = input "c" : i1
# CHECK-NEXT:   output "o0" %12
# CHECK-NEXT:   %3 = const 0x9 : i4
# CHECK-NEXT:   %4 = and %0, %1 : i4
# CHECK-NEXT:   %5 = or %0, %1 : i4
# CHECK-NEXT:   %6 = const 0x6 : i4
# CHECK-NEXT:   %7 = and %5, %6 : i4
# CHECK-NEXT:   %8 = or %4, %7 : i4
# CHECK-NEXT:   %9 = extract %8, 0 : i3
# CHECK-NEXT:   %10 = concat %9, %2 : i4
# CHECK-NEXT:   %11 = xor %0, %1, %3 : i4
# CHECK-NEXT:   %12 = icmp eq %11, %10 : i1
# CHECK-NEXT: }
