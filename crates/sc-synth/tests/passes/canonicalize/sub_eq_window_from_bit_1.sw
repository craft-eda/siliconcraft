# RUN: word(canonicalize)
# MUTATE: fold.add_eq_window_no_carry
# MUTATE: fold.add_eq_sub_plain
sc.word 1
module "top" {
  %0 = input "a" : i5
  %1 = input "b" : i5
  %2 = const 0x0 : i3
  %3 = sub %0, %1 : i5
  %4 = extract %3, 1 : i3
  %5 = icmp eq %4, %2 : i1
  output "o0" %5
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i5
# CHECK-NEXT:   %1 = input "b" : i5
# CHECK-NEXT:   output "o0" %17
# CHECK-NEXT:   %2 = extract %0, 1 : i3
# CHECK-NEXT:   %3 = extract %1, 1 : i3
# CHECK-NEXT:   %4 = not %3 : i3
# CHECK-NEXT:   %5 = and %2, %4 : i3
# CHECK-NEXT:   %6 = or %2, %4 : i3
# CHECK-NEXT:   %7 = or %5, %6 : i3
# CHECK-NEXT:   %8 = extract %7, 0 : i2
# CHECK-NEXT:   %9 = extract %0, 0 : i1
# CHECK-NEXT:   %10 = extract %1, 0 : i1
# CHECK-NEXT:   %11 = not %10 : i1
# CHECK-NEXT:   %12 = and %9, %11 : i1
# CHECK-NEXT:   %13 = or %9, %11 : i1
# CHECK-NEXT:   %14 = or %12, %13 : i1
# CHECK-NEXT:   %15 = concat %8, %14 : i3
# CHECK-NEXT:   %16 = xor %2, %4 : i3
# CHECK-NEXT:   %17 = icmp eq %16, %15 : i1
# CHECK-NEXT: }
