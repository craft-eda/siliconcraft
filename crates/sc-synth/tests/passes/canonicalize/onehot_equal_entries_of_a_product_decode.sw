# RUN: word(canonicalize)
# MUTATE: fold.onehot_same_first
sc.word 1
module "top" {
  %0 = input "p" : i4
  %1 = input "q" : i4
  %2 = input "a" : i1
  %3 = input "b" : i1
  %4 = const 0x0 : i1
  %5 = const 0x1 : i1
  %6 = icmp eq %2, %4 : i1
  %7 = icmp eq %2, %5 : i1
  %8 = icmp eq %3, %4 : i1
  %9 = icmp eq %3, %5 : i1
  %10 = and %6, %8 : i1
  %11 = and %6, %9 : i1
  %12 = and %7, %8 : i1
  %13 = concat %12, %11, %10 : i3
  %14 = onehot_mux %13, %0, %1, %0 : i4
  output "o0" %14
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "p" : i4
# CHECK-NEXT:   %1 = input "q" : i4
# CHECK-NEXT:   %2 = input "a" : i1
# CHECK-NEXT:   %3 = input "b" : i1
# CHECK-NEXT:   output "o0" %15
# CHECK-NEXT:   %4 = const 0x0 : i1
# CHECK-NEXT:   %5 = const 0x1 : i1
# CHECK-NEXT:   %6 = icmp eq %2, %4 : i1
# CHECK-NEXT:   %7 = icmp eq %2, %5 : i1
# CHECK-NEXT:   %8 = icmp eq %3, %4 : i1
# CHECK-NEXT:   %9 = icmp eq %3, %5 : i1
# CHECK-NEXT:   %10 = and %6, %8 : i1
# CHECK-NEXT:   %11 = and %6, %9 : i1
# CHECK-NEXT:   %12 = and %7, %8 : i1
# CHECK-NEXT:   %13 = or %10, %12 : i1
# CHECK-NEXT:   %14 = concat %11, %13 : i2
# CHECK-NEXT:   %15 = onehot_mux %14, %0, %1 : i4
# CHECK-NEXT: }
