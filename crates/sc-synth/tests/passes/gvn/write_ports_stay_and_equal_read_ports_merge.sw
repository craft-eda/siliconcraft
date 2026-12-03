# RUN: word(gvn)
# MUTATE: gvn.merge_write_ports
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "a" : i2
  %2 = input "d" : i2
  %3 = input "s" : i1
  %4 = memory "m[0:3][1:0]" : !array<4 x i2>
  %5 = const 0x3 : i2
  %6 = add %2, %2 : i2
  %7 = add %2, %2 : i2
  write_port %4, %0, %1, %3, %6, %5 prio 0
  write_port %4, %0, %1, %3, %7, %5 prio 1
  %8 = read_port %4, %1 : i2
  %9 = read_port %4, %1 : i2
  output "r0" %8
  output "r1" %9
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "a" : i2
# CHECK-NEXT:   %2 = input "d" : i2
# CHECK-NEXT:   %3 = input "s" : i1
# CHECK-NEXT:   %4 = memory "m[0:3][1:0]" : !array<4 x i2>
# CHECK-NEXT:   %5 = const 0x3 : i2
# CHECK-NEXT:   %6 = add %2, %2 : i2
# CHECK-NEXT:   write_port %4, %0, %1, %3, %6, %5 prio 0
# CHECK-NEXT:   write_port %4, %0, %1, %3, %6, %5 prio 1
# CHECK-NEXT:   %7 = read_port %4, %1 : i2
# CHECK-NEXT:   output "r0" %7
# CHECK-NEXT:   output "r1" %7
# CHECK-NEXT: }
