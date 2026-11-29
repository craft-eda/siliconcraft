# RUN: word(canonicalize)
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = icmp ugt %0, %1 : i1
  %3 = icmp uge %0, %1 : i1
  %4 = icmp ult %0, %1 : i1
  %5 = icmp ule %0, %1 : i1
  %6 = icmp ne %0, %1 : i1
  %7 = icmp eq %0, %0 : i1
  %8 = icmp ult %0, %0 : i1
  output "o0" %2
  output "o1" %3
  output "o2" %4
  output "o3" %5
  output "o4" %6
  output "o5" %7
  output "o6" %8
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   output "o0" %2
# CHECK-NEXT:   output "o1" %4
# CHECK-NEXT:   output "o2" %3
# CHECK-NEXT:   output "o3" %5
# CHECK-NEXT:   output "o4" %7
# CHECK-NEXT:   output "o5" %8
# CHECK-NEXT:   output "o6" %9
# CHECK-NEXT:   %2 = icmp ult %1, %0 : i1
# CHECK-NEXT:   %3 = icmp ult %0, %1 : i1
# CHECK-NEXT:   %4 = not %3 : i1
# CHECK-NEXT:   %5 = not %2 : i1
# CHECK-NEXT:   %6 = icmp eq %0, %1 : i1
# CHECK-NEXT:   %7 = not %6 : i1
# CHECK-NEXT:   %8 = const 0x1 : i1
# CHECK-NEXT:   %9 = const 0x0 : i1
# CHECK-NEXT: }
