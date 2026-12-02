# RUN: word(ff_extract)
# MUTATE: ff_extract.lost_enable_term
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "s" : i1
  %2 = input "t" : i1
  %3 = input "x" : i4
  %4 = mux %2, %3, %6 : i4
  %5 = mux %1, %4, %6 : i4
  %6 = reg "q[3:0]" %0, %5 : i4
  output "q" %6
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "s" : i1
# CHECK-NEXT:   %2 = input "t" : i1
# CHECK-NEXT:   %3 = input "x" : i4
# CHECK-NEXT:   %4 = reg "q[3:0]" %0, %3 en %5 : i4
# CHECK-NEXT:   output "q" %4
# CHECK-NEXT:   %5 = and %1, %2 : i1
# CHECK-NEXT: }
