# RUN: word(gvn)
# MUTATE: gvn.merge_write_ports
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "a" : i1
  %2 = input "x" : i1
  %3 = input "y" : i1
  %4 = input "e" : i1
  %5 = memory "m[0:1][0:0]" : !array<2 x i1>
  %6 = const 0x1 : i1
  write_port %5, %0, %1, %4, %2, %6 prio 0
  write_port %5, %0, %1, %4, %3, %6 prio 1
  write_port %5, %0, %1, %4, %2, %6 prio 2
  %7 = read_port %5, %1 : i1
  output "r" %7
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "a" : i1
# CHECK-NEXT:   %2 = input "x" : i1
# CHECK-NEXT:   %3 = input "y" : i1
# CHECK-NEXT:   %4 = input "e" : i1
# CHECK-NEXT:   %5 = memory "m[0:1][0:0]" : !array<2 x i1>
# CHECK-NEXT:   %6 = const 0x1 : i1
# CHECK-NEXT:   write_port %5, %0, %1, %4, %2, %6 prio 0
# CHECK-NEXT:   write_port %5, %0, %1, %4, %3, %6 prio 1
# CHECK-NEXT:   write_port %5, %0, %1, %4, %2, %6 prio 2
# CHECK-NEXT:   %7 = read_port %5, %1 : i1
# CHECK-NEXT:   output "r" %7
# CHECK-NEXT: }
