# RUN: word(width_reduce)
# MUTATE: width_reduce.shl_narrow
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = shl %0, %1 : i4
  %3 = extract %2, 0 : i3
  output "o0" %3
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   output "o0" %10
# CHECK-NEXT:   %2 = extract %0, 0 : i3
# CHECK-NEXT:   %3 = extract %1, 0 : i3
# CHECK-NEXT:   %4 = extract %1, 3 : i1
# CHECK-NEXT:   %5 = or_r %4 : i1
# CHECK-NEXT:   %6 = replicate %5, 3 : i3
# CHECK-NEXT:   %7 = or %3, %6 : i3
# CHECK-NEXT:   %8 = shl %2, %7 : i3
# CHECK-NEXT:   %9 = zext %8 : i4
# CHECK-NEXT:   %10 = extract %9, 0 : i3
# CHECK-NEXT: }
