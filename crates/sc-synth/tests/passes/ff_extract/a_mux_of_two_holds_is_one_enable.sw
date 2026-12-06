# RUN: word(ff_extract)
# MUTATE: ff_extract.onehot_no_cond_entry
# MUTATE: ff_extract.onehot_cond_flip
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "s" : i1
  %2 = input "ca" : i1
  %3 = input "cb" : i1
  %4 = input "x" : i4
  %5 = input "y" : i4
  %6 = mux %2, %4, %9 : i4
  %7 = mux %3, %5, %9 : i4
  %8 = mux %1, %6, %7 : i4
  %9 = reg "q[3:0]" %0, %8 : i4
  output "q" %9
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "s" : i1
# CHECK-NEXT:   %2 = input "ca" : i1
# CHECK-NEXT:   %3 = input "cb" : i1
# CHECK-NEXT:   %4 = input "x" : i4
# CHECK-NEXT:   %5 = input "y" : i4
# CHECK-NEXT:   %6 = reg "q[3:0]" %0, %13 en %14 : i4
# CHECK-NEXT:   output "q" %6
# CHECK-NEXT:   %7 = not %1 : i1
# CHECK-NEXT:   %8 = not %3 : i1
# CHECK-NEXT:   %9 = and %7, %8 : i1
# CHECK-NEXT:   %10 = not %2 : i1
# CHECK-NEXT:   %11 = and %1, %10 : i1
# CHECK-NEXT:   %12 = or %9, %11 : i1
# CHECK-NEXT:   %13 = mux %1, %4, %5 : i4
# CHECK-NEXT:   %14 = not %12 : i1
# CHECK-NEXT: }
