# RUN: word(ff_extract)
# MUTATE: ff_extract.onehot_unproved
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "a" : i1
  %2 = input "b" : i1
  %3 = input "c" : i1
  %4 = input "x" : i4
  %5 = input "y" : i4
  %6 = concat %3, %2, %1 : i3
  %7 = onehot_mux %6, %4, %8, %5 : i4
  %8 = reg "q[3:0]" %0, %7 : i4
  output "q" %8
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "a" : i1
# CHECK-NEXT:   %2 = input "b" : i1
# CHECK-NEXT:   %3 = input "c" : i1
# CHECK-NEXT:   %4 = input "x" : i4
# CHECK-NEXT:   %5 = input "y" : i4
# CHECK-NEXT:   %6 = concat %3, %2, %1 : i3
# CHECK-NEXT:   %7 = onehot_mux %6, %4, %8, %5 : i4
# CHECK-NEXT:   %8 = reg "q[3:0]" %0, %7 : i4
# CHECK-NEXT:   output "q" %8
# CHECK-NEXT: }
