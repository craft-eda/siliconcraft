# RUN: word(ff_extract)
# MUTATE: ff_extract.nested_no_descend
# MUTATE: ff_extract.reset_polarity
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "s" : i1
  %2 = input "a" : i1
  %3 = input "b" : i1
  %4 = input "x" : i4
  %5 = input "y" : i4
  %6 = input "z" : i4
  %7 = input "r" : i1
  %8 = const 0x0 : i4
  %9 = mux %3, %4, %13 : i4
  %10 = mux %2, %9, %5 : i4
  %11 = mux %1, %10, %6 : i4
  %12 = mux %7, %8, %11 : i4
  %13 = reg "q[3:0]" %0, %12 : i4
  output "q" %13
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
# CHECK-NEXT:   %7 = input "r" : i1
# CHECK-NEXT:   %8 = const 0x0 : i4
# CHECK-NEXT:   %9 = reg "q[3:0]" %0, %14 en %15 rst sync %7, %8 : i4
# CHECK-NEXT:   output "q" %9
# CHECK-NEXT:   %10 = not %3 : i1
# CHECK-NEXT:   %11 = and %2, %10 : i1
# CHECK-NEXT:   %12 = mux %2, %4, %5 : i4
# CHECK-NEXT:   %13 = and %1, %11 : i1
# CHECK-NEXT:   %14 = mux %1, %12, %6 : i4
# CHECK-NEXT:   %15 = not %13 : i1
# CHECK-NEXT: }
