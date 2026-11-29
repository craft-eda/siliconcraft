# RUN: word(canonicalize)
# MUTATE: fold.arm_complement
sc.word 1
module "top" {
  %0 = input "m" : i2
  %1 = input "a" : i3
  %2 = input "x" : i3
  %3 = input "y" : i3
  %4 = const 0x1 : i2
  %5 = const 0x2 : i2
  %6 = icmp eq %0, %4 : i1
  %7 = icmp eq %0, %5 : i1
  %8 = mux %6, %2, %3 : i3
  %9 = icmp ult %1, %8 : i1
  %10 = concat %6, %7 : i2
  %11 = onehot_mux %10, %9, %9 : i1
  %12 = icmp ult %1, %2 : i1
  %13 = icmp ult %1, %3 : i1
  output "o0" %11
  output "o1" %12
  output "o2" %13
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "m" : i2
# CHECK-NEXT:   %1 = input "a" : i3
# CHECK-NEXT:   %2 = input "x" : i3
# CHECK-NEXT:   %3 = input "y" : i3
# CHECK-NEXT:   output "o0" %11
# CHECK-NEXT:   output "o1" %9
# CHECK-NEXT:   output "o2" %10
# CHECK-NEXT:   %4 = const 0x1 : i2
# CHECK-NEXT:   %5 = const 0x2 : i2
# CHECK-NEXT:   %6 = icmp eq %0, %4 : i1
# CHECK-NEXT:   %7 = icmp eq %0, %5 : i1
# CHECK-NEXT:   %8 = concat %6, %7 : i2
# CHECK-NEXT:   %9 = icmp ult %1, %2 : i1
# CHECK-NEXT:   %10 = icmp ult %1, %3 : i1
# CHECK-NEXT:   %11 = onehot_mux %8, %10, %9 : i1
# CHECK-NEXT: }
