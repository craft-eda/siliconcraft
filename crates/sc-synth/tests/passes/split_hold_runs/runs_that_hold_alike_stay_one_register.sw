# RUN: word(split_hold_runs)
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "h" : i1
  %2 = input "xlo" : i4
  %3 = input "xhi" : i4
  %4 = reg "r[7:0]" %0, %9 : i8
  %5 = extract %4, 0 : i4
  %6 = extract %4, 4 : i4
  %7 = mux %1, %2, %5 : i4
  %8 = mux %1, %3, %6 : i4
  %9 = concat %8, %7 : i8
  output "o" %4
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "h" : i1
# CHECK-NEXT:   %2 = input "xlo" : i4
# CHECK-NEXT:   %3 = input "xhi" : i4
# CHECK-NEXT:   %4 = reg "r[7:0]" %0, %9 : i8
# CHECK-NEXT:   %5 = extract %4, 0 : i4
# CHECK-NEXT:   %6 = extract %4, 4 : i4
# CHECK-NEXT:   %7 = mux %1, %2, %5 : i4
# CHECK-NEXT:   %8 = mux %1, %3, %6 : i4
# CHECK-NEXT:   %9 = concat %8, %7 : i8
# CHECK-NEXT:   output "o" %4
# CHECK-NEXT: }
