# RUN: word(canonicalize)
# MUTATE: fold.onehot_same_first
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = input "c" : i4
  %3 = input "x" : i2
  %4 = const 0x0 : i2
  %5 = const 0x1 : i2
  %6 = const 0x2 : i2
  %7 = icmp eq %3, %4 : i1
  %8 = icmp eq %3, %5 : i1
  %9 = icmp eq %3, %6 : i1
  %10 = or %7, %8, %9 : i1
  %11 = not %10 : i1
  %12 = concat %11, %9, %8, %7 : i4
  %13 = onehot_mux %12, %0, %1, %0, %2 : i4
  output "o0" %13
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   %2 = input "c" : i4
# CHECK-NEXT:   %3 = input "x" : i2
# CHECK-NEXT:   output "o0" %14
# CHECK-NEXT:   %4 = const 0x0 : i2
# CHECK-NEXT:   %5 = const 0x1 : i2
# CHECK-NEXT:   %6 = const 0x2 : i2
# CHECK-NEXT:   %7 = icmp eq %3, %4 : i1
# CHECK-NEXT:   %8 = icmp eq %3, %5 : i1
# CHECK-NEXT:   %9 = icmp eq %3, %6 : i1
# CHECK-NEXT:   %10 = or %7, %8, %9 : i1
# CHECK-NEXT:   %11 = not %10 : i1
# CHECK-NEXT:   %12 = or %7, %9 : i1
# CHECK-NEXT:   %13 = concat %11, %8, %12 : i3
# CHECK-NEXT:   %14 = onehot_mux %13, %0, %1, %2 : i4
# CHECK-NEXT: }
