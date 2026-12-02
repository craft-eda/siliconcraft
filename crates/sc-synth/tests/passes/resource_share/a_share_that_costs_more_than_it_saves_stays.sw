# RUN: word(resource_share)
# MUTATE: resource_share.no_gain_check
sc.word 1
module "top" {
  %0 = input "a" : i16
  %1 = input "b" : i16
  %2 = input "c" : i16
  %3 = input "d" : i16
  %4 = input "s" : i1
  %5 = icmp ult %0, %1 : i1
  %6 = icmp ult %2, %3 : i1
  %7 = mux %4, %5, %6 : i1
  output "o" %7
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i16
# CHECK-NEXT:   %1 = input "b" : i16
# CHECK-NEXT:   %2 = input "c" : i16
# CHECK-NEXT:   %3 = input "d" : i16
# CHECK-NEXT:   %4 = input "s" : i1
# CHECK-NEXT:   %5 = icmp ult %0, %1 : i1
# CHECK-NEXT:   %6 = icmp ult %2, %3 : i1
# CHECK-NEXT:   %7 = mux %4, %5, %6 : i1
# CHECK-NEXT:   output "o" %7
# CHECK-NEXT: }
