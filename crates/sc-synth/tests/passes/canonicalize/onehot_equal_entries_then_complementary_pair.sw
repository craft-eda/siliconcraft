# RUN: word(canonicalize)
# MUTATE: fold.onehot_same_first
# MUTATE: fold.onehot_pair_swap
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = input "x" : i2
  %3 = const 0x0 : i2
  %4 = const 0x2 : i2
  %5 = icmp eq %2, %3 : i1
  %6 = icmp eq %2, %4 : i1
  %7 = or %5, %6 : i1
  %8 = not %7 : i1
  %9 = concat %6, %8, %5 : i3
  %10 = onehot_mux %9, %0, %1, %0 : i4
  output "o0" %10
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   %2 = input "x" : i2
# CHECK-NEXT:   output "o0" %8
# CHECK-NEXT:   %3 = const 0x0 : i2
# CHECK-NEXT:   %4 = const 0x2 : i2
# CHECK-NEXT:   %5 = icmp eq %2, %3 : i1
# CHECK-NEXT:   %6 = icmp eq %2, %4 : i1
# CHECK-NEXT:   %7 = or %5, %6 : i1
# CHECK-NEXT:   %8 = mux %7, %0, %1 : i4
# CHECK-NEXT: }
