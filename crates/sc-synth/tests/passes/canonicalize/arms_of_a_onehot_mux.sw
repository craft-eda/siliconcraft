# RUN: word(canonicalize)
# MUTATE: fold.arm_complement
sc.word 1
module "top" {
  %0 = input "m" : i2
  %1 = input "a" : i3
  %2 = input "x" : i3
  %3 = input "y" : i3
  %4 = input "e" : i1
  %5 = const 0x1 : i2
  %6 = const 0x2 : i2
  %7 = icmp eq %0, %5 : i1
  %8 = icmp eq %0, %6 : i1
  %9 = mux %7, %2, %3 : i3
  %10 = icmp ult %1, %9 : i1
  %11 = concat %7, %8 : i2
  %12 = and %10, %4 : i1
  %13 = onehot_mux %11, %10, %12 : i1
  %14 = icmp ult %1, %2 : i1
  %15 = icmp ult %1, %3 : i1
  output "o0" %13
  output "o1" %14
  output "o2" %15
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "m" : i2
# CHECK-NEXT:   %1 = input "a" : i3
# CHECK-NEXT:   %2 = input "x" : i3
# CHECK-NEXT:   %3 = input "y" : i3
# CHECK-NEXT:   %4 = input "e" : i1
# CHECK-NEXT:   output "o0" %13
# CHECK-NEXT:   output "o1" %10
# CHECK-NEXT:   output "o2" %11
# CHECK-NEXT:   %5 = const 0x1 : i2
# CHECK-NEXT:   %6 = const 0x2 : i2
# CHECK-NEXT:   %7 = icmp eq %0, %5 : i1
# CHECK-NEXT:   %8 = icmp eq %0, %6 : i1
# CHECK-NEXT:   %9 = concat %7, %8 : i2
# CHECK-NEXT:   %10 = icmp ult %1, %2 : i1
# CHECK-NEXT:   %11 = icmp ult %1, %3 : i1
# CHECK-NEXT:   %12 = and %10, %4 : i1
# CHECK-NEXT:   %13 = onehot_mux %9, %11, %12 : i1
# CHECK-NEXT: }
