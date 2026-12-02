# RUN: word(ff_extract)
# MUTATE: ff_extract.reset_polarity
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "r" : i1
  %2 = input "x" : i4
  %3 = const 0x0 : i4
  %4 = mux %1, %2, %3 : i4
  %5 = reg "q[3:0]" %0, %4 : i4
  output "q" %5
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "r" : i1
# CHECK-NEXT:   %2 = input "x" : i4
# CHECK-NEXT:   %3 = const 0x0 : i4
# CHECK-NEXT:   %4 = reg "q[3:0]" %0, %2 rst sync %5, %3 : i4
# CHECK-NEXT:   output "q" %4
# CHECK-NEXT:   %5 = not %1 : i1
# CHECK-NEXT: }
