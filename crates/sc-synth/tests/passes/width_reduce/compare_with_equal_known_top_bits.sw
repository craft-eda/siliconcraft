# RUN: word(width_reduce)
# MUTATE: width_reduce.icmp_prefix
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = const 0x8 : i4
  %3 = or %0, %2 : i4
  %4 = or %1, %2 : i4
  %5 = icmp ult %3, %4 : i1
  %6 = icmp slt %3, %4 : i1
  output "o0" %5
  output "o1" %6
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   output "o0" %7
# CHECK-NEXT:   output "o1" %7
# CHECK-NEXT:   %2 = const 0x8 : i4
# CHECK-NEXT:   %3 = or %0, %2 : i4
# CHECK-NEXT:   %4 = or %1, %2 : i4
# CHECK-NEXT:   %5 = extract %3, 0 : i3
# CHECK-NEXT:   %6 = extract %4, 0 : i3
# CHECK-NEXT:   %7 = icmp ult %5, %6 : i1
# CHECK-NEXT: }
