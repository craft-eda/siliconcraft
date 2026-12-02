# RUN: word(canonicalize)
sc.word 1
module "top" {
  %0 = input "a" : i3
  %1 = input "b" : i3
  %2 = input "c" : i3
  %3 = sub %0, %1 : i3
  %4 = icmp ult %0, %1 : i1
  %5 = not %4 : i1
  %6 = mux %5, %2, %0 : i3
  output "o0" %3
  output "o1" %6
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i3
# CHECK-NEXT:   %1 = input "b" : i3
# CHECK-NEXT:   %2 = input "c" : i3
# CHECK-NEXT:   output "o0" %8
# CHECK-NEXT:   output "o1" %7
# CHECK-NEXT:   %3 = zext %0 : i4
# CHECK-NEXT:   %4 = zext %1 : i4
# CHECK-NEXT:   %5 = sub %3, %4 : i4
# CHECK-NEXT:   %6 = extract %5, 3 : i1
# CHECK-NEXT:   %7 = mux %6, %0, %2 : i3
# CHECK-NEXT:   %8 = extract %5, 0 : i3
# CHECK-NEXT: }
