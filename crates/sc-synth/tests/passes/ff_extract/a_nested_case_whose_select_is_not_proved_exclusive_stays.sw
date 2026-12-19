# RUN: word(ff_extract)
# MUTATE: ff_extract.onehot_unproved
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "s" : i1
  %2 = input "a" : i1
  %3 = input "b" : i1
  %4 = input "c" : i1
  %5 = input "r" : i1
  %6 = input "x" : i4
  %7 = input "y" : i4
  %8 = input "z" : i4
  %9 = concat %4, %3, %2 : i3
  %10 = mux %5, %7, %13 : i4
  %11 = onehot_mux %9, %6, %10, %13 : i4
  %12 = mux %1, %11, %8 : i4
  %13 = reg "q[3:0]" %0, %12 : i4
  output "q" %13
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "s" : i1
# CHECK-NEXT:   %2 = input "a" : i1
# CHECK-NEXT:   %3 = input "b" : i1
# CHECK-NEXT:   %4 = input "c" : i1
# CHECK-NEXT:   %5 = input "r" : i1
# CHECK-NEXT:   %6 = input "x" : i4
# CHECK-NEXT:   %7 = input "y" : i4
# CHECK-NEXT:   %8 = input "z" : i4
# CHECK-NEXT:   %9 = concat %4, %3, %2 : i3
# CHECK-NEXT:   %10 = mux %5, %7, %13 : i4
# CHECK-NEXT:   %11 = onehot_mux %9, %6, %10, %13 : i4
# CHECK-NEXT:   %12 = mux %1, %11, %8 : i4
# CHECK-NEXT:   %13 = reg "q[3:0]" %0, %12 : i4
# CHECK-NEXT:   output "q" %13
# CHECK-NEXT: }
