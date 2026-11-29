# RUN: word(width_reduce)
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = const 0x7 : i4
  %3 = icmp ule %0, %2 : i1
  %4 = divu %0, %1 : i4
  %5 = const 0x0 : i4
  %6 = mux %3, %4, %5 : i4
  output "o0" %6
  output "o1" %4
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   %2 = const 0x7 : i4
# CHECK-NEXT:   %3 = icmp ule %0, %2 : i1
# CHECK-NEXT:   %4 = divu %0, %1 : i4
# CHECK-NEXT:   %5 = const 0x0 : i4
# CHECK-NEXT:   %6 = mux %3, %4, %5 : i4
# CHECK-NEXT:   output "o0" %6
# CHECK-NEXT:   output "o1" %4
# CHECK-NEXT: }
