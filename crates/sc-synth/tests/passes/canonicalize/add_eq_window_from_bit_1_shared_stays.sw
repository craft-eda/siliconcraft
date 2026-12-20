# RUN: word(canonicalize)
sc.word 1
module "top" {
  %0 = input "a" : i5
  %1 = input "b" : i5
  %2 = const 0x0 : i4
  %3 = zext %0 : i6
  %4 = zext %1 : i6
  %5 = add %3, %4 : i6
  %6 = extract %5, 1 : i4
  %7 = icmp eq %6, %2 : i1
  output "o0" %7
  output "o1" %6
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i5
# CHECK-NEXT:   %1 = input "b" : i5
# CHECK-NEXT:   %2 = const 0x0 : i4
# CHECK-NEXT:   %3 = zext %0 : i6
# CHECK-NEXT:   %4 = zext %1 : i6
# CHECK-NEXT:   %5 = add %3, %4 : i6
# CHECK-NEXT:   %6 = extract %5, 1 : i4
# CHECK-NEXT:   %7 = icmp eq %6, %2 : i1
# CHECK-NEXT:   output "o0" %7
# CHECK-NEXT:   output "o1" %6
# CHECK-NEXT: }
