# RUN: word(ff_extract)
# MUTATE: ff_extract.nested_under_enable_reset
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "s" : i1
  %2 = input "a" : i1
  %3 = input "b" : i1
  %4 = input "x" : i4
  %5 = input "y" : i4
  %6 = input "z" : i4
  %7 = input "e" : i1
  %8 = input "r" : i1
  %9 = const 0x0 : i4
  %10 = mux %3, %4, %15 : i4
  %11 = mux %2, %10, %5 : i4
  %12 = mux %1, %11, %6 : i4
  %13 = mux %8, %9, %12 : i4
  %14 = mux %7, %13, %15 : i4
  %15 = reg "q[3:0]" %0, %14 : i4
  output "q" %15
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
# CHECK-NEXT:   %7 = input "e" : i1
# CHECK-NEXT:   %8 = input "r" : i1
# CHECK-NEXT:   %9 = const 0x0 : i4
# CHECK-NEXT:   %10 = mux %3, %4, %13 : i4
# CHECK-NEXT:   %11 = mux %2, %10, %5 : i4
# CHECK-NEXT:   %12 = mux %1, %11, %6 : i4
# CHECK-NEXT:   %13 = reg "q[3:0]" %0, %12 en %7 rst sync_en %8, %9 : i4
# CHECK-NEXT:   output "q" %13
# CHECK-NEXT: }
