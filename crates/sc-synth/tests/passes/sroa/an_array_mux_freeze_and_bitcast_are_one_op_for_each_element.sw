# RUN: word(sroa)
# MUTATE: sroa.swap_rows
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "sel" : i1
  %2 = input "x" : i2
  %3 = input "y" : i2
  %4 = array_create %2, %3 : !array<2 x i2>
  %5 = freeze %4 : !array<2 x i2>
  %6 = reg "q[0:1][1:0]" %0, %7 : !array<2 x i2>
  %7 = mux %1, %5, %6 : !array<2 x i2>
  %8 = bitcast %6 : i4
  output "o" %8
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "sel" : i1
# CHECK-NEXT:   %2 = input "x" : i2
# CHECK-NEXT:   %3 = input "y" : i2
# CHECK-NEXT:   output "o" %10
# CHECK-NEXT:   %4 = reg "q[0][1:0]" %0, %8 : i2
# CHECK-NEXT:   %5 = reg "q[1][1:0]" %0, %9 : i2
# CHECK-NEXT:   %6 = freeze %2 : i2
# CHECK-NEXT:   %7 = freeze %3 : i2
# CHECK-NEXT:   %8 = mux %1, %6, %4 : i2
# CHECK-NEXT:   %9 = mux %1, %7, %5 : i2
# CHECK-NEXT:   %10 = concat %5, %4 : i4
# CHECK-NEXT: }
