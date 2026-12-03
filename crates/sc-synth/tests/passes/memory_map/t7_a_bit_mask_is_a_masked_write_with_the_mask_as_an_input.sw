# RUN: word(memory_map, sroa, ff_extract)
# MUTATE: memory_map.mask_invert
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "we" : i1
  %2 = input "a" : i1
  %3 = input "d" : i3
  %4 = input "m" : i3
  %5 = memory "m3[0:1][2:0]" : !array<2 x i3>
  write_port %5, %0, %2, %1, %3, %4 prio 0
  %6 = input "ra" : i1
  %7 = read_port %5, %6 : i3 anchor 0
  output "q3" %7
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "we" : i1
# CHECK-NEXT:   %2 = input "a" : i1
# CHECK-NEXT:   %3 = input "d" : i3
# CHECK-NEXT:   %4 = input "m" : i3
# CHECK-NEXT:   %5 = input "ra" : i1
# CHECK-NEXT:   output "q3" %19
# CHECK-NEXT:   %6 = and %3, %4 : i3
# CHECK-NEXT:   %7 = not %4 : i3
# CHECK-NEXT:   %8 = reg "m3[0][2:0]" %0, %11 en %20 : i3
# CHECK-NEXT:   %9 = reg "m3[1][2:0]" %0, %15 en %21 : i3
# CHECK-NEXT:   %10 = and %8, %7 : i3
# CHECK-NEXT:   %11 = or %6, %10 : i3
# CHECK-NEXT:   %12 = const 0x0 : i1
# CHECK-NEXT:   %13 = icmp eq %2, %12 : i1
# CHECK-NEXT:   %14 = and %9, %7 : i3
# CHECK-NEXT:   %15 = or %6, %14 : i3
# CHECK-NEXT:   %16 = const 0x1 : i1
# CHECK-NEXT:   %17 = icmp eq %2, %16 : i1
# CHECK-NEXT:   %18 = array_create %8, %9 : !array<2 x i3>
# CHECK-NEXT:   %19 = array_get %18, %5 : i3 anchor 0
# CHECK-NEXT:   %20 = and %1, %13 : i1
# CHECK-NEXT:   %21 = and %1, %17 : i1
# CHECK-NEXT: }
