# RUN: word(memory_map, sroa, ff_extract)
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "we" : i1
  %2 = input "a" : i1
  %3 = input "d" : i2
  %4 = memory "m[0:1][1:0]" : !array<2 x i2>
  %5 = const 0x3 : i2
  write_port %4, %0, %2, %1, %3, %5 prio 0
  %6 = input "ra" : i1
  %7 = read_port %4, %6 : i2 anchor 0
  output "o" %7
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "we" : i1
# CHECK-NEXT:   %2 = input "a" : i1
# CHECK-NEXT:   %3 = input "d" : i2
# CHECK-NEXT:   %4 = input "ra" : i1
# CHECK-NEXT:   output "o" %13
# CHECK-NEXT:   %5 = const 0x3 : i2
# CHECK-NEXT:   %6 = reg "m[0][1:0]" %0, %3 en %14 : i2
# CHECK-NEXT:   %7 = reg "m[1][1:0]" %0, %3 en %15 : i2
# CHECK-NEXT:   %8 = const 0x0 : i1
# CHECK-NEXT:   %9 = icmp eq %2, %8 : i1
# CHECK-NEXT:   %10 = const 0x1 : i1
# CHECK-NEXT:   %11 = icmp eq %2, %10 : i1
# CHECK-NEXT:   %12 = array_create %6, %7 : !array<2 x i2>
# CHECK-NEXT:   %13 = array_get %12, %4 : i2 anchor 0
# CHECK-NEXT:   %14 = and %1, %9 : i1
# CHECK-NEXT:   %15 = and %1, %11 : i1
# CHECK-NEXT: }
