# RUN: word(canonicalize)
# MUTATE: fold.add_eq_plain_k
sc.word 1
module "top" {
  %0 = input "a" : i3
  %1 = input "b" : i4
  %2 = const 0x6 : i4
  %3 = sext %0 : i6
  %4 = sext %1 : i6
  %5 = add %3, %4 : i6
  %6 = extract %5, 0 : i4
  %7 = icmp eq %6, %2 : i1
  output "o0" %7
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i3
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   output "o0" %13
# CHECK-NEXT:   %2 = const 0x6 : i4
# CHECK-NEXT:   %3 = sext %0 : i4
# CHECK-NEXT:   %4 = and %3, %1 : i4
# CHECK-NEXT:   %5 = or %3, %1 : i4
# CHECK-NEXT:   %6 = const 0x9 : i4
# CHECK-NEXT:   %7 = and %5, %6 : i4
# CHECK-NEXT:   %8 = or %4, %7 : i4
# CHECK-NEXT:   %9 = extract %8, 0 : i3
# CHECK-NEXT:   %10 = const 0x0 : i1
# CHECK-NEXT:   %11 = concat %9, %10 : i4
# CHECK-NEXT:   %12 = xor %3, %1, %2 : i4
# CHECK-NEXT:   %13 = icmp eq %12, %11 : i1
# CHECK-NEXT: }
