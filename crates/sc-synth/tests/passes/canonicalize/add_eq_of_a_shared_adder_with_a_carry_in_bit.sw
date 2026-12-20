# RUN: word(canonicalize{add_eq_shared=true})
# MUTATE: fold.add_eq_window_no_carry
# MUTATE: fold.add_eq_own_bit
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = input "negate" : i1
  %3 = const 0x1 : i1
  %4 = concat %0, %3 : i5
  %5 = const 0x0 : i1
  %6 = concat %1, %5 : i5
  %7 = const 0x1f : i5
  %8 = xor %6, %7 : i5
  %9 = mux %2, %8, %6 : i5
  %10 = zext %4 : i6
  %11 = zext %9 : i6
  %12 = add %10, %11 : i6
  %13 = extract %12, 1 : i4
  %14 = const 0x0 : i4
  %15 = icmp eq %13, %14 : i1
  output "is_equal" %15
  output "result" %13
  output "result_ext" %12
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   %2 = input "negate" : i1
# CHECK-NEXT:   output "is_equal" %22
# CHECK-NEXT:   output "result" %13
# CHECK-NEXT:   output "result_ext" %12
# CHECK-NEXT:   %3 = const 0x1 : i1
# CHECK-NEXT:   %4 = concat %0, %3 : i5
# CHECK-NEXT:   %5 = const 0x0 : i1
# CHECK-NEXT:   %6 = concat %1, %5 : i5
# CHECK-NEXT:   %7 = const 0x1f : i5
# CHECK-NEXT:   %8 = xor %6, %7 : i5
# CHECK-NEXT:   %9 = mux %2, %8, %6 : i5
# CHECK-NEXT:   %10 = zext %4 : i6
# CHECK-NEXT:   %11 = zext %9 : i6
# CHECK-NEXT:   %12 = add %10, %11 : i6
# CHECK-NEXT:   %13 = extract %12, 1 : i4
# CHECK-NEXT:   %14 = extract %9, 1 : i4
# CHECK-NEXT:   %15 = and %0, %14 : i4
# CHECK-NEXT:   %16 = or %0, %14 : i4
# CHECK-NEXT:   %17 = or %15, %16 : i4
# CHECK-NEXT:   %18 = extract %17, 0 : i3
# CHECK-NEXT:   %19 = extract %9, 0 : i1
# CHECK-NEXT:   %20 = concat %18, %19 : i4
# CHECK-NEXT:   %21 = xor %0, %14 : i4
# CHECK-NEXT:   %22 = icmp eq %21, %20 : i1
# CHECK-NEXT: }
