# RUN: word(split_hold_runs)
# MUTATE: split_hold_runs.join_order
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "h" : i1
  %2 = input "flush" : i1
  %3 = input "xlo" : i4
  %4 = input "xhi" : i4
  %5 = reg "r[7:0]" %0, %12 : i8
  %6 = extract %5, 0 : i4
  %7 = extract %5, 4 : i4
  %8 = mux %1, %3, %6 : i4
  %9 = mux %1, %4, %7 : i4
  %10 = const 0x0 : i4
  %11 = mux %2, %10, %9 : i4
  %12 = concat %11, %8 : i8
  output "o" %5
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "h" : i1
# CHECK-NEXT:   %2 = input "flush" : i1
# CHECK-NEXT:   %3 = input "xlo" : i4
# CHECK-NEXT:   %4 = input "xhi" : i4
# CHECK-NEXT:   output "o" %5
# CHECK-NEXT:   %5 = concat %14, %13 : i8
# CHECK-NEXT:   %6 = extract %5, 0 : i4
# CHECK-NEXT:   %7 = extract %5, 4 : i4
# CHECK-NEXT:   %8 = mux %1, %3, %6 : i4
# CHECK-NEXT:   %9 = mux %1, %4, %7 : i4
# CHECK-NEXT:   %10 = const 0x0 : i4
# CHECK-NEXT:   %11 = mux %2, %10, %9 : i4
# CHECK-NEXT:   %12 = concat %11, %8 : i8
# CHECK-NEXT:   %13 = reg "r[3:0]" %0, %8 : i4
# CHECK-NEXT:   %14 = reg "r[7:4]" %0, %11 : i4
# CHECK-NEXT: }
