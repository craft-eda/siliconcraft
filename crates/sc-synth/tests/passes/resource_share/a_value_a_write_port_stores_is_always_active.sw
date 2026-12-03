# RUN: word(resource_share)
# MUTATE: resource_share.write_port_not_observed
sc.word 1
module "top" {
  %0 = input "a" : i2
  %1 = input "b" : i2
  %2 = input "c" : i2
  %3 = input "d" : i2
  %4 = input "s" : i1
  %5 = input "clk" : i1
  %6 = input "ad" : i1
  %7 = input "en" : i1
  %8 = const 0x0 : i2
  %9 = const 0x3 : i2
  %10 = memory "m[0:1][1:0]" : !array<2 x i2>
  %11 = add %0, %1 : i2
  %12 = add %2, %3 : i2
  %13 = mux %4, %11, %8 : i2
  %14 = mux %4, %8, %12 : i2
  write_port %10, %5, %6, %7, %11, %9 prio 0
  %15 = read_port %10, %6 : i2
  output "r" %15
  output "o1" %13
  output "o2" %14
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i2
# CHECK-NEXT:   %1 = input "b" : i2
# CHECK-NEXT:   %2 = input "c" : i2
# CHECK-NEXT:   %3 = input "d" : i2
# CHECK-NEXT:   %4 = input "s" : i1
# CHECK-NEXT:   %5 = input "clk" : i1
# CHECK-NEXT:   %6 = input "ad" : i1
# CHECK-NEXT:   %7 = input "en" : i1
# CHECK-NEXT:   %8 = const 0x0 : i2
# CHECK-NEXT:   %9 = const 0x3 : i2
# CHECK-NEXT:   %10 = memory "m[0:1][1:0]" : !array<2 x i2>
# CHECK-NEXT:   %11 = add %0, %1 : i2
# CHECK-NEXT:   %12 = add %2, %3 : i2
# CHECK-NEXT:   %13 = mux %4, %11, %8 : i2
# CHECK-NEXT:   %14 = mux %4, %8, %12 : i2
# CHECK-NEXT:   write_port %10, %5, %6, %7, %11, %9 prio 0
# CHECK-NEXT:   %15 = read_port %10, %6 : i2
# CHECK-NEXT:   output "r" %15
# CHECK-NEXT:   output "o1" %13
# CHECK-NEXT:   output "o2" %14
# CHECK-NEXT: }
