# RUN: word(split_hold_runs)
# MUTATE: split_hold_runs.split_without_hold
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "h" : i1
  %2 = input "x" : i8
  %3 = reg "r[7:0]" %0, %8 : i8
  %4 = extract %3, 5 : i3
  %5 = extract %2, 5 : i3
  %6 = mux %1, %5, %4 : i3
  %7 = extract %2, 0 : i5
  %8 = concat %6, %7 : i8
  output "o" %3
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "h" : i1
# CHECK-NEXT:   %2 = input "x" : i8
# CHECK-NEXT:   %3 = reg "r[7:0]" %0, %8 : i8
# CHECK-NEXT:   %4 = extract %3, 5 : i3
# CHECK-NEXT:   %5 = extract %2, 5 : i3
# CHECK-NEXT:   %6 = mux %1, %5, %4 : i3
# CHECK-NEXT:   %7 = extract %2, 0 : i5
# CHECK-NEXT:   %8 = concat %6, %7 : i8
# CHECK-NEXT:   output "o" %3
# CHECK-NEXT: }
