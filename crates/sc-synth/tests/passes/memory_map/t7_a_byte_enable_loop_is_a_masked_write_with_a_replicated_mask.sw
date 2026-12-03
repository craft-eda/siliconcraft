# RUN: word(memory_map, sroa, ff_extract)
# MUTATE: memory_map.mask_invert
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "we" : i1
  %2 = input "a" : i1
  %3 = input "d" : i4
  %4 = input "be" : i2
  %5 = extract %4, 0 : i1
  %6 = extract %4, 1 : i1
  %7 = replicate %5, 2 : i2
  %8 = replicate %6, 2 : i2
  %9 = concat %8, %7 : i4
  %10 = memory "m2[0:1][3:0]" : !array<2 x i4>
  write_port %10, %0, %2, %1, %3, %9 prio 0
  %11 = input "ra" : i1
  %12 = read_port %10, %11 : i4 anchor 0
  output "q2" %12
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "we" : i1
# CHECK-NEXT:   %2 = input "a" : i1
# CHECK-NEXT:   %3 = input "d" : i4
# CHECK-NEXT:   %4 = input "be" : i2
# CHECK-NEXT:   %5 = input "ra" : i1
# CHECK-NEXT:   output "q2" %24
# CHECK-NEXT:   %6 = extract %4, 0 : i1
# CHECK-NEXT:   %7 = extract %4, 1 : i1
# CHECK-NEXT:   %8 = replicate %6, 2 : i2
# CHECK-NEXT:   %9 = replicate %7, 2 : i2
# CHECK-NEXT:   %10 = concat %9, %8 : i4
# CHECK-NEXT:   %11 = and %3, %10 : i4
# CHECK-NEXT:   %12 = not %10 : i4
# CHECK-NEXT:   %13 = reg "m2[0][3:0]" %0, %16 en %25 : i4
# CHECK-NEXT:   %14 = reg "m2[1][3:0]" %0, %20 en %26 : i4
# CHECK-NEXT:   %15 = and %13, %12 : i4
# CHECK-NEXT:   %16 = or %11, %15 : i4
# CHECK-NEXT:   %17 = const 0x0 : i1
# CHECK-NEXT:   %18 = icmp eq %2, %17 : i1
# CHECK-NEXT:   %19 = and %14, %12 : i4
# CHECK-NEXT:   %20 = or %11, %19 : i4
# CHECK-NEXT:   %21 = const 0x1 : i1
# CHECK-NEXT:   %22 = icmp eq %2, %21 : i1
# CHECK-NEXT:   %23 = array_create %13, %14 : !array<2 x i4>
# CHECK-NEXT:   %24 = array_get %23, %5 : i4 anchor 0
# CHECK-NEXT:   %25 = and %1, %18 : i1
# CHECK-NEXT:   %26 = and %1, %22 : i1
# CHECK-NEXT: }
