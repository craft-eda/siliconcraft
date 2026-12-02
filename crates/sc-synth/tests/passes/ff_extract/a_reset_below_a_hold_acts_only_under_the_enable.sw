# RUN: word(ff_extract)
# MUTATE: ff_extract.reset_over_enable
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "s" : i1
  %2 = input "r" : i1
  %3 = input "x" : i4
  %4 = const 0x0 : i4
  %5 = mux %2, %4, %3 : i4
  %6 = mux %1, %5, %7 : i4
  %7 = reg "q[3:0]" %0, %6 : i4
  output "q" %7
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "s" : i1
# CHECK-NEXT:   %2 = input "r" : i1
# CHECK-NEXT:   %3 = input "x" : i4
# CHECK-NEXT:   %4 = const 0x0 : i4
# CHECK-NEXT:   %5 = reg "q[3:0]" %0, %3 en %1 rst sync_en %2, %4 : i4
# CHECK-NEXT:   output "q" %5
# CHECK-NEXT: }
