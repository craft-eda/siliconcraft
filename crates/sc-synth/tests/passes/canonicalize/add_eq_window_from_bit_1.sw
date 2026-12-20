# RUN: word(canonicalize{add_eq_shared=true})
# MUTATE: fold.add_eq_window_no_carry
sc.word 1
module "top" {
  %0 = input "a" : i5
  %1 = input "b" : i5
  %2 = const 0x0 : i4
  %3 = zext %0 : i6
  %4 = zext %1 : i6
  %5 = add %3, %4 : i6
  %6 = extract %5, 1 : i4
  %7 = icmp eq %6, %2 : i1
  output "o0" %7
  output "o1" %6
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i5
# CHECK-NEXT:   %1 = input "b" : i5
# CHECK-NEXT:   output "o0" %17
# CHECK-NEXT:   output "o1" %5
# CHECK-NEXT:   %2 = zext %0 : i6
# CHECK-NEXT:   %3 = zext %1 : i6
# CHECK-NEXT:   %4 = add %2, %3 : i6
# CHECK-NEXT:   %5 = extract %4, 1 : i4
# CHECK-NEXT:   %6 = extract %0, 1 : i4
# CHECK-NEXT:   %7 = extract %1, 1 : i4
# CHECK-NEXT:   %8 = and %6, %7 : i4
# CHECK-NEXT:   %9 = or %6, %7 : i4
# CHECK-NEXT:   %10 = or %8, %9 : i4
# CHECK-NEXT:   %11 = extract %10, 0 : i3
# CHECK-NEXT:   %12 = extract %0, 0 : i1
# CHECK-NEXT:   %13 = extract %1, 0 : i1
# CHECK-NEXT:   %14 = and %12, %13 : i1
# CHECK-NEXT:   %15 = concat %11, %14 : i4
# CHECK-NEXT:   %16 = xor %6, %7 : i4
# CHECK-NEXT:   %17 = icmp eq %16, %15 : i1
# CHECK-NEXT: }
