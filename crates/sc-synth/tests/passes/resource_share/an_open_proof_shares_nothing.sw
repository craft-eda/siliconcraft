# RUN: word(resource_share{conflicts=1})
# MUTATE: resource_share.open_shares
sc.word 1
module "top" {
  %0 = input "a" : i16
  %1 = input "b" : i16
  %2 = input "c" : i16
  %3 = input "d" : i16
  %4 = const 0x0 : i16
  %5 = icmp ult %0, %1 : i1
  %6 = icmp ult %1, %0 : i1
  %7 = add %2, %3 : i16
  %8 = add %0, %3 : i16
  %9 = mux %5, %7, %4 : i16
  %10 = mux %6, %8, %4 : i16
  output "o1" %9
  output "o2" %10
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i16
# CHECK-NEXT:   %1 = input "b" : i16
# CHECK-NEXT:   %2 = input "c" : i16
# CHECK-NEXT:   %3 = input "d" : i16
# CHECK-NEXT:   %4 = const 0x0 : i16
# CHECK-NEXT:   %5 = icmp ult %0, %1 : i1
# CHECK-NEXT:   %6 = icmp ult %1, %0 : i1
# CHECK-NEXT:   %7 = add %2, %3 : i16
# CHECK-NEXT:   %8 = add %0, %3 : i16
# CHECK-NEXT:   %9 = mux %5, %7, %4 : i16
# CHECK-NEXT:   %10 = mux %6, %8, %4 : i16
# CHECK-NEXT:   output "o1" %9
# CHECK-NEXT:   output "o2" %10
# CHECK-NEXT: }
