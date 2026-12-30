# RUN: word(split_hold_runs)
# MUTATE: split_hold_runs.reset_from_low
# MUTATE: split_hold_runs.drop_enable
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "rst" : i1
  %2 = input "en" : i1
  %3 = input "h" : i1
  %4 = input "flush" : i1
  %5 = input "x" : i8
  %6 = const 0xa5 : i8
  %7 = reg "r[7:0]" %0, %15 en %2 rst async %1, %6 : i8
  %8 = extract %7, 0 : i4
  %9 = extract %7, 4 : i4
  %10 = extract %5, 0 : i4
  %11 = extract %5, 4 : i4
  %12 = mux %3, %10, %8 : i4
  %13 = const 0x0 : i4
  %14 = mux %4, %13, %11 : i4
  %15 = concat %14, %12 : i8
  output "o" %7
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "rst" : i1
# CHECK-NEXT:   %2 = input "en" : i1
# CHECK-NEXT:   %3 = input "h" : i1
# CHECK-NEXT:   %4 = input "flush" : i1
# CHECK-NEXT:   %5 = input "x" : i8
# CHECK-NEXT:   output "o" %6
# CHECK-NEXT:   %6 = concat %18, %16 : i8
# CHECK-NEXT:   %7 = extract %6, 0 : i4
# CHECK-NEXT:   %8 = extract %6, 4 : i4
# CHECK-NEXT:   %9 = extract %5, 0 : i4
# CHECK-NEXT:   %10 = extract %5, 4 : i4
# CHECK-NEXT:   %11 = mux %3, %9, %7 : i4
# CHECK-NEXT:   %12 = const 0x0 : i4
# CHECK-NEXT:   %13 = mux %4, %12, %10 : i4
# CHECK-NEXT:   %14 = concat %13, %11 : i8
# CHECK-NEXT:   %15 = const 0x5 : i4
# CHECK-NEXT:   %16 = reg "r[3:0]" %0, %11 en %2 rst async %1, %15 : i4
# CHECK-NEXT:   %17 = const 0xa : i4
# CHECK-NEXT:   %18 = reg "r[7:4]" %0, %13 en %2 rst async %1, %17 : i4
# CHECK-NEXT: }
