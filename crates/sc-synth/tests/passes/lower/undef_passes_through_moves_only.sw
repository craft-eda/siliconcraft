# RUN: word(refine_undef,lower)
sc.word 1
module "top" {
  %0 = input "s" : i1
  %1 = input "a3" : i3
  %2 = input "b4" : i4
  %3 = undef : i1 anchor 0
  %4 = replicate %3, 3 : i3
  %5 = mux %0, %4, %1 : i3
  %6 = undef : i2 anchor 1
  %7 = zext %6 : i4
  %8 = mux %0, %7, %2 : i4
  %9 = undef : i2 anchor 2
  %10 = sext %9 : i4
  %11 = mux %0, %10, %2 : i4
  %12 = undef : i3 anchor 3
  %13 = and %12, %1 : i3
  %14 = mux %0, %13, %1 : i3
  output "rep" %5
  output "zext" %8
  output "sext" %11
  output "and" %14
}
# CHECK: sc.bit 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %1 = input "s" 0
# CHECK-NEXT:   %2 = input "a3" 0
# CHECK-NEXT:   %3 = input "a3" 1
# CHECK-NEXT:   %4 = input "a3" 2
# CHECK-NEXT:   %5 = input "b4" 0
# CHECK-NEXT:   %6 = input "b4" 1
# CHECK-NEXT:   %7 = input "b4" 2
# CHECK-NEXT:   %8 = input "b4" 3
# CHECK-NEXT:   %9 = and ~%1, %2
# CHECK-NEXT:   %10 = and ~%1, %3
# CHECK-NEXT:   %11 = and ~%1, %4
# CHECK-NEXT:   %12 = and ~%1, %5
# CHECK-NEXT:   %13 = and ~%1, %6
# CHECK-NEXT:   %14 = and ~%1, %7
# CHECK-NEXT:   %15 = and ~%1, %8
# CHECK-NEXT:   output "rep" 0 %9
# CHECK-NEXT:   output "rep" 1 %10
# CHECK-NEXT:   output "rep" 2 %11
# CHECK-NEXT:   output "zext" 0 %12
# CHECK-NEXT:   output "zext" 1 %13
# CHECK-NEXT:   output "zext" 2 %14
# CHECK-NEXT:   output "zext" 3 %15
# CHECK-NEXT:   output "sext" 0 %12
# CHECK-NEXT:   output "sext" 1 %13
# CHECK-NEXT:   output "sext" 2 %14
# CHECK-NEXT:   output "sext" 3 %15
# CHECK-NEXT:   output "and" 0 %9
# CHECK-NEXT:   output "and" 1 %10
# CHECK-NEXT:   output "and" 2 %11
# CHECK-NEXT: }
