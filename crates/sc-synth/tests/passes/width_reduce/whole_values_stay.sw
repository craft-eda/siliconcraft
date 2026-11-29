# RUN: word(width_reduce)
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = add %0, %1 : i4
  %3 = sub %0, %1 : i4
  %4 = mul %0, %1 : i4
  %5 = neg %0 : i4
  %6 = shl %0, %1 : i4
  %7 = const 0x1 : i4
  %8 = and %0, %7 : i4
  output "o0" %2
  output "o1" %3
  output "o2" %4
  output "o3" %5
  output "o4" %6
  output "o5" %8
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   %2 = add %0, %1 : i4
# CHECK-NEXT:   %3 = sub %0, %1 : i4
# CHECK-NEXT:   %4 = mul %0, %1 : i4
# CHECK-NEXT:   %5 = neg %0 : i4
# CHECK-NEXT:   %6 = shl %0, %1 : i4
# CHECK-NEXT:   %7 = const 0x1 : i4
# CHECK-NEXT:   %8 = and %0, %7 : i4
# CHECK-NEXT:   output "o0" %2
# CHECK-NEXT:   output "o1" %3
# CHECK-NEXT:   output "o2" %4
# CHECK-NEXT:   output "o3" %5
# CHECK-NEXT:   output "o4" %6
# CHECK-NEXT:   output "o5" %8
# CHECK-NEXT: }
