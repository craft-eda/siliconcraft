# RUN: word(width_reduce)
# MUTATE: width_reduce.add_narrow
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = add %0, %1 : i4
  %3 = add %2, %1 : i4
  %4 = extract %3, 0 : i3
  output "o0" %4
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   output "o0" %7
# CHECK-NEXT:   %2 = extract %0, 0 : i3
# CHECK-NEXT:   %3 = extract %1, 0 : i3
# CHECK-NEXT:   %4 = add %2, %3 : i3
# CHECK-NEXT:   %5 = add %4, %3 : i3
# CHECK-NEXT:   %6 = zext %5 : i4
# CHECK-NEXT:   %7 = extract %6, 0 : i3
# CHECK-NEXT: }
