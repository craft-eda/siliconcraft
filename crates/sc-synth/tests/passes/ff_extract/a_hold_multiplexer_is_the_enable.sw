# RUN: word(ff_extract)
# MUTATE: ff_extract.enable_polarity
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "s" : i1
  %2 = input "x" : i4
  %3 = mux %1, %2, %4 : i4
  %4 = reg "q[3:0]" %0, %3 : i4
  output "q" %4
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "s" : i1
# CHECK-NEXT:   %2 = input "x" : i4
# CHECK-NEXT:   %3 = reg "q[3:0]" %0, %2 en %1 : i4
# CHECK-NEXT:   output "q" %3
# CHECK-NEXT: }
