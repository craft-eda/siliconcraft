# RUN: word(canonicalize)
# MUTATE: fold.add_ult_no_one
sc.word 1
module "top" {
  %0 = input "a" : i3
  %1 = input "b" : i3
  %2 = input "c" : i4
  %3 = zext %0 : i4
  %4 = zext %1 : i4
  %5 = add %3, %4 : i4
  %6 = icmp ult %5, %2 : i1
  output "o0" %6
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i3
# CHECK-NEXT:   %1 = input "b" : i3
# CHECK-NEXT:   %2 = input "c" : i4
# CHECK-NEXT:   output "o0" %9
# CHECK-NEXT:   %3 = zext %0 : i5
# CHECK-NEXT:   %4 = zext %1 : i5
# CHECK-NEXT:   %5 = zext %2 : i5
# CHECK-NEXT:   %6 = not %5 : i5
# CHECK-NEXT:   %7 = const 0x1 : i5
# CHECK-NEXT:   %8 = add %3, %4, %6, %7 : i5
# CHECK-NEXT:   %9 = extract %8, 4 : i1
# CHECK-NEXT: }
