# RUN: word(sroa)
# MUTATE: sroa.swap_rows
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "rst" : i1
  %2 = input "d" : i4
  %3 = const 0x9 : !array<2 x i2>
  %4 = reg "a[0:1][1:0]" %0, %6 rst sync %1, %3 : !array<2 x i2>
  %5 = reg "b[0:1][1:0]" %0, %6 rst async %1, %3 : !array<2 x i2>
  %6 = bitcast %2 : !array<2 x i2>
  %7 = bitcast %4 : i4
  %8 = bitcast %5 : i4
  output "a" %7
  output "b" %8
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "rst" : i1
# CHECK-NEXT:   %2 = input "d" : i4
# CHECK-NEXT:   output "a" %11
# CHECK-NEXT:   output "b" %12
# CHECK-NEXT:   %3 = reg "a[0][1:0]" %0, %9 rst sync %1, %7 : i2
# CHECK-NEXT:   %4 = reg "a[1][1:0]" %0, %10 rst sync %1, %8 : i2
# CHECK-NEXT:   %5 = reg "b[0][1:0]" %0, %9 rst async %1, %7 : i2
# CHECK-NEXT:   %6 = reg "b[1][1:0]" %0, %10 rst async %1, %8 : i2
# CHECK-NEXT:   %7 = const 0x1 : i2
# CHECK-NEXT:   %8 = const 0x2 : i2
# CHECK-NEXT:   %9 = extract %2, 0 : i2
# CHECK-NEXT:   %10 = extract %2, 2 : i2
# CHECK-NEXT:   %11 = concat %4, %3 : i4
# CHECK-NEXT:   %12 = concat %6, %5 : i4
# CHECK-NEXT: }
