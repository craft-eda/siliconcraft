# RUN: word(canonicalize)
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = input "s" : i1
  %3 = input "t" : i1
  %4 = const 0x1 : i1
  %5 = const 0x0 : i1
  %6 = mux %4, %0, %1 : i4
  %7 = mux %5, %0, %1 : i4
  %8 = mux %2, %0, %0 : i4
  %9 = mux %2, %4, %5 : i1
  %10 = mux %2, %5, %4 : i1
  %11 = mux %2, %0, %1 : i4
  %12 = mux %3, %11, %1 : i4
  output "o0" %6
  output "o1" %7
  output "o2" %8
  output "o3" %9
  output "o4" %10
  output "o5" %12
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   %2 = input "s" : i1
# CHECK-NEXT:   %3 = input "t" : i1
# CHECK-NEXT:   output "o0" %0
# CHECK-NEXT:   output "o1" %1
# CHECK-NEXT:   output "o2" %0
# CHECK-NEXT:   output "o3" %2
# CHECK-NEXT:   output "o4" %6
# CHECK-NEXT:   output "o5" %5
# CHECK-NEXT:   %4 = mux %2, %0, %1 : i4
# CHECK-NEXT:   %5 = mux %3, %4, %1 : i4
# CHECK-NEXT:   %6 = not %2 : i1
# CHECK-NEXT: }
