# RUN: word(ff_extract)
# MUTATE: ff_extract.enable_under_reset_dropped
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "e" : i1
  %2 = input "r" : i1
  %3 = input "y" : i4
  %4 = const 0x0 : i4
  %5 = mux %1, %3, %6 : i4
  %6 = reg "q[3:0]" %0, %5 en %1 rst sync_en %2, %4 : i4
  output "q" %6
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "e" : i1
# CHECK-NEXT:   %2 = input "r" : i1
# CHECK-NEXT:   %3 = input "y" : i4
# CHECK-NEXT:   %4 = const 0x0 : i4
# CHECK-NEXT:   %5 = mux %1, %3, %6 : i4
# CHECK-NEXT:   %6 = reg "q[3:0]" %0, %5 en %1 rst sync_en %2, %4 : i4
# CHECK-NEXT:   output "q" %6
# CHECK-NEXT: }
