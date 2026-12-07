# RUN: word(canonicalize)
sc.word 1
module "top" {
  %0 = input "a" : i3
  %1 = extract %0, 2 : i1
  %2 = replicate %1, 3 : i3
  %3 = concat %2, %0 : i6
  %4 = extract %0, 0 : i1
  %5 = replicate %4, 3 : i3
  %6 = concat %5, %0 : i6
  output "y" %3
  output "z" %6
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i3
# CHECK-NEXT:   output "y" %4
# CHECK-NEXT:   output "z" %3
# CHECK-NEXT:   %1 = extract %0, 0 : i1
# CHECK-NEXT:   %2 = replicate %1, 3 : i3
# CHECK-NEXT:   %3 = concat %2, %0 : i6
# CHECK-NEXT:   %4 = sext %0 : i6
# CHECK-NEXT: }
