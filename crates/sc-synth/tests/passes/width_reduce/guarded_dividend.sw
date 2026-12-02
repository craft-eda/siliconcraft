# RUN: word(width_reduce)
# MUTATE: width_reduce.guarded_dividend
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
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   output "o0" %8
# CHECK-NEXT:   %2 = const 0x7 : i4
# CHECK-NEXT:   %3 = icmp ule %0, %2 : i1
# CHECK-NEXT:   %4 = const 0x0 : i4
# CHECK-NEXT:   %5 = extract %0, 0 : i3
# CHECK-NEXT:   %6 = zext %5 : i4
# CHECK-NEXT:   %7 = divu %6, %1 : i4
# CHECK-NEXT:   %8 = mux %3, %7, %4 : i4
# CHECK-NEXT: }
