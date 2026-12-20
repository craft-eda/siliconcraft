# RUN: word(canonicalize)
# MUTATE: fold.sub_eq_any_k
# MUTATE: fold.add_eq_sub_plain
# MUTATE: fold.add_eq_no_carry_in
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = const 0x3 : i4
  %3 = sub %0, %1 : i4
  %4 = icmp ne %3, %2 : i1
  output "o0" %4
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   output "o0" %14
# CHECK-NEXT:   %2 = const 0x3 : i4
# CHECK-NEXT:   %3 = not %1 : i4
# CHECK-NEXT:   %4 = and %0, %3 : i4
# CHECK-NEXT:   %5 = or %0, %3 : i4
# CHECK-NEXT:   %6 = const 0xc : i4
# CHECK-NEXT:   %7 = and %5, %6 : i4
# CHECK-NEXT:   %8 = or %4, %7 : i4
# CHECK-NEXT:   %9 = extract %8, 0 : i3
# CHECK-NEXT:   %10 = const 0x1 : i1
# CHECK-NEXT:   %11 = concat %9, %10 : i4
# CHECK-NEXT:   %12 = xor %0, %3, %2 : i4
# CHECK-NEXT:   %13 = icmp eq %12, %11 : i1
# CHECK-NEXT:   %14 = not %13 : i1
# CHECK-NEXT: }
