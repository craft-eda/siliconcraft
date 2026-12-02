# RUN: word(ff_extract)
# MUTATE: ff_extract.enable_unproved
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "e" : i1
  %2 = input "x" : i4
  %3 = reg "q[3:0]" %0, %2 en %1 : i4
  output "q" %3
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "e" : i1
# CHECK-NEXT:   %2 = input "x" : i4
# CHECK-NEXT:   %3 = reg "q[3:0]" %0, %2 en %1 : i4
# CHECK-NEXT:   output "q" %3
# CHECK-NEXT: }
