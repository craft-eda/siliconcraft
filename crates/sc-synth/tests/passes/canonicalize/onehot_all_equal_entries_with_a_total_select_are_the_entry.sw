# RUN: word(canonicalize)
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "x" : i1
  %2 = const 0x0 : i1
  %3 = const 0x1 : i1
  %4 = icmp eq %1, %2 : i1
  %5 = icmp eq %1, %3 : i1
  %6 = concat %5, %4 : i2
  %7 = onehot_mux %6, %0, %0 : i4
  output "o0" %7
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "x" : i1
# CHECK-NEXT:   output "o0" %0
# CHECK-NEXT: }
