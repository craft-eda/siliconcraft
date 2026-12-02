# RUN: word(canonicalize)
# MUTATE: fold.onehot_same_unproved
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "x" : i2
  %2 = const 0x0 : i2
  %3 = const 0x1 : i2
  %4 = icmp eq %1, %2 : i1
  %5 = icmp eq %1, %3 : i1
  %6 = concat %5, %4 : i2
  %7 = onehot_mux %6, %0, %0 : i4
  output "o0" %7
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "x" : i2
# CHECK-NEXT:   %2 = const 0x0 : i2
# CHECK-NEXT:   %3 = const 0x1 : i2
# CHECK-NEXT:   %4 = icmp eq %1, %2 : i1
# CHECK-NEXT:   %5 = icmp eq %1, %3 : i1
# CHECK-NEXT:   %6 = concat %5, %4 : i2
# CHECK-NEXT:   %7 = onehot_mux %6, %0, %0 : i4
# CHECK-NEXT:   output "o0" %7
# CHECK-NEXT: }
