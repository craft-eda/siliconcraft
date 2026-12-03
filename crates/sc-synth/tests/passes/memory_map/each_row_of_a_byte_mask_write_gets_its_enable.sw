# RUN: word(memory_map, sroa, ff_extract)
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "we" : i1
  %2 = input "a" : i1
  %3 = input "d" : i4
  %4 = memory "m[0:1][3:0]" : !array<2 x i4>
  %5 = const 0xc : i4
  write_port %4, %0, %2, %1, %3, %5 prio 0
  %6 = input "ra" : i1
  %7 = read_port %4, %6 : i4 anchor 0
  output "o" %7
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "we" : i1
# CHECK-NEXT:   %2 = input "a" : i1
# CHECK-NEXT:   %3 = input "d" : i4
# CHECK-NEXT:   %4 = input "ra" : i1
# CHECK-NEXT:   output "o" %18
# CHECK-NEXT:   %5 = const 0xc : i4
# CHECK-NEXT:   %6 = extract %3, 2 : i2
# CHECK-NEXT:   %7 = reg "m[0][3:0]" %0, %10 en %19 : i4
# CHECK-NEXT:   %8 = reg "m[1][3:0]" %0, %14 en %20 : i4
# CHECK-NEXT:   %9 = extract %7, 0 : i2
# CHECK-NEXT:   %10 = concat %6, %9 : i4
# CHECK-NEXT:   %11 = const 0x0 : i1
# CHECK-NEXT:   %12 = icmp eq %2, %11 : i1
# CHECK-NEXT:   %13 = extract %8, 0 : i2
# CHECK-NEXT:   %14 = concat %6, %13 : i4
# CHECK-NEXT:   %15 = const 0x1 : i1
# CHECK-NEXT:   %16 = icmp eq %2, %15 : i1
# CHECK-NEXT:   %17 = array_create %7, %8 : !array<2 x i4>
# CHECK-NEXT:   %18 = array_get %17, %4 : i4 anchor 0
# CHECK-NEXT:   %19 = and %1, %12 : i1
# CHECK-NEXT:   %20 = and %1, %16 : i1
# CHECK-NEXT: }
