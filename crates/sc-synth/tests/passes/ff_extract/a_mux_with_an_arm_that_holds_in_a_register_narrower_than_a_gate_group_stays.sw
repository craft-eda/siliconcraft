# RUN: word(ff_extract)
# MUTATE: ff_extract.onehot_narrow
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "a" : i1
  %2 = input "b" : i1
  %3 = input "x" : i3
  %4 = input "y" : i3
  %5 = mux %2, %4, %7 : i3
  %6 = mux %1, %3, %5 : i3
  %7 = reg "q[2:0]" %0, %6 : i3
  output "q" %7
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "a" : i1
# CHECK-NEXT:   %2 = input "b" : i1
# CHECK-NEXT:   %3 = input "x" : i3
# CHECK-NEXT:   %4 = input "y" : i3
# CHECK-NEXT:   %5 = mux %2, %4, %7 : i3
# CHECK-NEXT:   %6 = mux %1, %3, %5 : i3
# CHECK-NEXT:   %7 = reg "q[2:0]" %0, %6 : i3
# CHECK-NEXT:   output "q" %7
# CHECK-NEXT: }
