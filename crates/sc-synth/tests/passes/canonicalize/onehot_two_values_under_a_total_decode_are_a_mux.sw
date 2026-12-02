# RUN: word(canonicalize)
# MUTATE: fold.onehot_pair_swap
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = input "x" : i2
  %3 = const 0x0 : i2
  %4 = const 0x1 : i2
  %5 = const 0x2 : i2
  %6 = const 0x3 : i2
  %7 = icmp eq %2, %3 : i1
  %8 = icmp eq %2, %4 : i1
  %9 = icmp eq %2, %5 : i1
  %10 = icmp eq %2, %6 : i1
  %11 = concat %10, %9, %8, %7 : i4
  %12 = onehot_mux %11, %0, %0, %1, %1 : i4
  output "o0" %12
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   %2 = input "x" : i2
# CHECK-NEXT:   output "o0" %8
# CHECK-NEXT:   %3 = const 0x0 : i2
# CHECK-NEXT:   %4 = const 0x1 : i2
# CHECK-NEXT:   %5 = icmp eq %2, %3 : i1
# CHECK-NEXT:   %6 = icmp eq %2, %4 : i1
# CHECK-NEXT:   %7 = or %5, %6 : i1
# CHECK-NEXT:   %8 = mux %7, %0, %1 : i4
# CHECK-NEXT: }
