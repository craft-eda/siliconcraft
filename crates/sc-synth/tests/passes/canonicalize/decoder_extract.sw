# RUN: word(canonicalize)
# MUTATE: fold.decoder_off_by_one
sc.word 1
module "top" {
  %0 = input "a" : i3
  %1 = zext %0 : i8
  %2 = const 0x1 : i8
  %3 = shl %2, %1 : i8
  %4 = extract %3, 0 : i1
  %5 = extract %3, 1 : i1
  %6 = extract %3, 3 : i1
  %7 = extract %3, 5 : i1
  %8 = extract %3, 7 : i1
  output "o0" %4
  output "o1" %5
  output "o2" %6
  output "o3" %7
  output "o4" %8
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i3
# CHECK-NEXT:   output "o0" %2
# CHECK-NEXT:   output "o1" %4
# CHECK-NEXT:   output "o2" %6
# CHECK-NEXT:   output "o3" %8
# CHECK-NEXT:   output "o4" %10
# CHECK-NEXT:   %1 = const 0x0 : i3
# CHECK-NEXT:   %2 = icmp eq %0, %1 : i1
# CHECK-NEXT:   %3 = const 0x1 : i3
# CHECK-NEXT:   %4 = icmp eq %0, %3 : i1
# CHECK-NEXT:   %5 = const 0x3 : i3
# CHECK-NEXT:   %6 = icmp eq %0, %5 : i1
# CHECK-NEXT:   %7 = const 0x5 : i3
# CHECK-NEXT:   %8 = icmp eq %0, %7 : i1
# CHECK-NEXT:   %9 = const 0x7 : i3
# CHECK-NEXT:   %10 = icmp eq %0, %9 : i1
# CHECK-NEXT: }
