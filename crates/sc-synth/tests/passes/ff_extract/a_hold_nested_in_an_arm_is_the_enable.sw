# RUN: word(ff_extract)
# MUTATE: ff_extract.nested_no_descend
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
# CHECK-NEXT:   %7 = reg "q[3:0]" %0, %12 en %13 : i4
# CHECK-NEXT:   output "q" %7
# CHECK-NEXT:   %8 = not %3 : i1
# CHECK-NEXT:   %9 = and %2, %8 : i1
# CHECK-NEXT:   %10 = mux %2, %4, %5 : i4
# CHECK-NEXT:   %11 = and %1, %9 : i1
# CHECK-NEXT:   %12 = mux %1, %10, %6 : i4
# CHECK-NEXT:   %13 = not %11 : i1
# CHECK-NEXT: }
