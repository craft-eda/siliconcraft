# RUN: word(width_reduce)
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = divu %0, %1 : i4
  %3 = modu %0, %1 : i4
  %4 = shl %0, %1 : i4
  %5 = shru %0, %1 : i4
  %6 = shrs %0, %1 : i4
  output "o0" %2
  output "o1" %3
  output "o2" %4
  output "o3" %5
  output "o4" %6
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   %2 = divu %0, %1 : i4
# CHECK-NEXT:   %3 = modu %0, %1 : i4
# CHECK-NEXT:   %4 = shl %0, %1 : i4
# CHECK-NEXT:   %5 = shru %0, %1 : i4
# CHECK-NEXT:   %6 = shrs %0, %1 : i4
# CHECK-NEXT:   output "o0" %2
# CHECK-NEXT:   output "o1" %3
# CHECK-NEXT:   output "o2" %4
# CHECK-NEXT:   output "o3" %5
# CHECK-NEXT:   output "o4" %6
# CHECK-NEXT: }
