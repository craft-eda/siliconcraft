# RUN: word(ff_extract)
# MUTATE: ff_extract.nested_shared
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "s" : i1
  %2 = input "a" : i1
  %3 = input "b" : i1
  %4 = input "x" : i4
  %5 = input "y" : i4
  %6 = input "z" : i4
  %7 = mux %3, %4, %10 : i4
  %8 = mux %2, %7, %5 : i4
  %9 = mux %1, %8, %6 : i4
  %10 = reg "q[3:0]" %0, %9 : i4
  output "q" %10
  output "o" %8
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "s" : i1
# CHECK-NEXT:   %2 = input "a" : i1
# CHECK-NEXT:   %3 = input "b" : i1
# CHECK-NEXT:   %4 = input "x" : i4
# CHECK-NEXT:   %5 = input "y" : i4
# CHECK-NEXT:   %6 = input "z" : i4
# CHECK-NEXT:   %7 = mux %3, %4, %10 : i4
# CHECK-NEXT:   %8 = mux %2, %7, %5 : i4
# CHECK-NEXT:   %9 = mux %1, %8, %6 : i4
# CHECK-NEXT:   %10 = reg "q[3:0]" %0, %9 : i4
# CHECK-NEXT:   output "q" %10
# CHECK-NEXT:   output "o" %8
# CHECK-NEXT: }
