# RUN: word(canonicalize)
# MUTATE: fold.add_eq_no_carry_in
# MUTATE: fold.add_eq_window_no_carry
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = input "c" : i1
  %3 = input "k" : i3
  %4 = zext %2 : i4
  %5 = add %0, %1, %4 : i4
  %6 = extract %5, 1 : i3
  %7 = icmp eq %6, %3 : i1
  output "o0" %7
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   %2 = input "c" : i1
# CHECK-NEXT:   %3 = input "k" : i3
# CHECK-NEXT:   output "o0" %20
# CHECK-NEXT:   %4 = extract %0, 1 : i3
# CHECK-NEXT:   %5 = extract %1, 1 : i3
# CHECK-NEXT:   %6 = and %4, %5 : i3
# CHECK-NEXT:   %7 = or %4, %5 : i3
# CHECK-NEXT:   %8 = not %3 : i3
# CHECK-NEXT:   %9 = and %7, %8 : i3
# CHECK-NEXT:   %10 = or %6, %9 : i3
# CHECK-NEXT:   %11 = extract %10, 0 : i2
# CHECK-NEXT:   %12 = extract %0, 0 : i1
# CHECK-NEXT:   %13 = extract %1, 0 : i1
# CHECK-NEXT:   %14 = and %12, %13 : i1
# CHECK-NEXT:   %15 = or %12, %13 : i1
# CHECK-NEXT:   %16 = and %15, %2 : i1
# CHECK-NEXT:   %17 = or %14, %16 : i1
# CHECK-NEXT:   %18 = concat %11, %17 : i3
# CHECK-NEXT:   %19 = xor %4, %5, %3 : i3
# CHECK-NEXT:   %20 = icmp eq %19, %18 : i1
# CHECK-NEXT: }
