# RUN: word(lower)
sc.word 1
module "vhdl_case_match" {
  %0 = input "req" : i4
  %1 = const 0x9 : i4
  %2 = and %0, %1 : i4
  %3 = const 0x8 : i4
  %4 = icmp eq %2, %3 : i1
  %5 = const 0x1 : i1
  %6 = const 0x0 : i1
  %7 = mux %4, %5, %6 : i1
  %8 = const 0x8 : i4
  %9 = and %0, %8 : i4
  %10 = icmp eq %9, %8 : i1
  %11 = const 0xc : i4
  %12 = and %0, %11 : i4
  %13 = const 0x4 : i4
  %14 = icmp eq %12, %13 : i1
  %15 = const 0x3 : i2
  %16 = const 0x2 : i2
  %17 = const 0x0 : i2
  %18 = mux %14, %16, %17 : i2
  %19 = mux %10, %15, %18 : i2
  output "grant" %19
  output "hit" %7
}
# CHECK: sc.bit 1
# CHECK-NEXT: module "vhdl_case_match" {
# CHECK-NEXT:   %1 = input "req" 0
# CHECK-NEXT:   %2 = input "req" 1
# CHECK-NEXT:   %3 = input "req" 2
# CHECK-NEXT:   %4 = input "req" 3
# CHECK-NEXT:   %5 = and ~%1, %4
# CHECK-NEXT:   %6 = and %3, ~%4
# CHECK-NEXT:   %7 = and ~%4, %6
# CHECK-NEXT:   %8 = and ~%4, ~%7
# CHECK-NEXT:   output "grant" 0 %4
# CHECK-NEXT:   output "grant" 1 ~%8
# CHECK-NEXT:   output "hit" 0 %5
# CHECK-NEXT: }
