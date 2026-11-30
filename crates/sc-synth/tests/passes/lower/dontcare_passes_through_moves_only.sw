# RUN: word(lower)
sc.word 1
module "top" {
  %0 = input "s" : i1
  %1 = input "a3" : i3
  %2 = input "b4" : i4
  %3 = dontcare : i1
  %4 = replicate %3, 3 : i3
  %5 = mux %0, %4, %1 : i3
  %6 = dontcare : i2
  %7 = zext %6 : i4
  %8 = mux %0, %7, %2 : i4
  %9 = dontcare : i2
  %10 = sext %9 : i4
  %11 = mux %0, %10, %2 : i4
  %12 = dontcare : i3
  %13 = and %12, %1 : i3
  %14 = mux %0, %13, %1 : i3
  output "rep" %5
  output "zext" %8
  output "sext" %11
  output "and" %14
}
# CHECK: sc.bit 1
# CHECK-NEXT: module "top" {
# CHECK:   %9 = and ~%1, %7
# CHECK-NEXT:   %10 = and ~%1, %8
# CHECK-NEXT:   %11 = and ~%1, %2
# CHECK-NEXT:   %12 = and ~%1, %3
# CHECK-NEXT:   %13 = and ~%1, %4
# CHECK-NEXT:   output "rep" 0 %2
# CHECK-NEXT:   output "rep" 1 %3
# CHECK-NEXT:   output "rep" 2 %4
# CHECK-NEXT:   output "zext" 0 %5
# CHECK-NEXT:   output "zext" 1 %6
# CHECK-NEXT:   output "zext" 2 %9
# CHECK-NEXT:   output "zext" 3 %10
# CHECK-NEXT:   output "sext" 0 %5
# CHECK-NEXT:   output "sext" 1 %6
# CHECK-NEXT:   output "sext" 2 %7
# CHECK-NEXT:   output "sext" 3 %8
# CHECK-NEXT:   output "and" 0 %11
# CHECK-NEXT:   output "and" 1 %12
# CHECK-NEXT:   output "and" 2 %13
# CHECK-NEXT: }
