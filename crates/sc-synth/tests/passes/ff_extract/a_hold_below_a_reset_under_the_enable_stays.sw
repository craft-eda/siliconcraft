# RUN: word(ff_extract)
# MUTATE: ff_extract.hold_below_enable_reset
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "e" : i1
  %2 = input "r" : i1
  %3 = input "h" : i1
  %4 = input "x" : i4
  %5 = const 0x0 : i4
  %6 = mux %3, %4, %7 : i4
  %7 = reg "q[3:0]" %0, %6 en %1 rst sync_en %2, %5 : i4
  output "q" %7
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "e" : i1
# CHECK-NEXT:   %2 = input "r" : i1
# CHECK-NEXT:   %3 = input "h" : i1
# CHECK-NEXT:   %4 = input "x" : i4
# CHECK-NEXT:   %5 = const 0x0 : i4
# CHECK-NEXT:   %6 = mux %3, %4, %7 : i4
# CHECK-NEXT:   %7 = reg "q[3:0]" %0, %6 en %1 rst sync_en %2, %5 : i4
# CHECK-NEXT:   output "q" %7
# CHECK-NEXT: }
