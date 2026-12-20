# RUN: word(canonicalize)
# MUTATE: fold.add_eq_own_bit
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = const 0x0 : i4
  %3 = add %0, %1 : i4
  %4 = icmp ne %3, %2 : i1
  output "o0" %4
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   output "o0" %10
# CHECK-NEXT:   %2 = and %0, %1 : i4
# CHECK-NEXT:   %3 = or %0, %1 : i4
# CHECK-NEXT:   %4 = or %2, %3 : i4
# CHECK-NEXT:   %5 = extract %4, 0 : i3
# CHECK-NEXT:   %6 = const 0x0 : i1
# CHECK-NEXT:   %7 = concat %5, %6 : i4
# CHECK-NEXT:   %8 = xor %0, %1 : i4
# CHECK-NEXT:   %9 = icmp eq %8, %7 : i1
# CHECK-NEXT:   %10 = not %9 : i1
# CHECK-NEXT: }
