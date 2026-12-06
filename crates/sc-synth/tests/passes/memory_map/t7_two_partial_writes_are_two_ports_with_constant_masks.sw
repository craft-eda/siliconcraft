# RUN: word(memory_map, sroa, ff_extract)
# MUTATE: memory_map.swap_priority
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "we" : i1
  %2 = input "a" : i1
  %3 = input "d" : i4
  %4 = input "be" : i2
  %5 = extract %4, 0 : i1
  %6 = extract %4, 1 : i1
  %7 = and %1, %5 : i1
  %8 = and %1, %6 : i1
  %9 = memory "m4[0:1][3:0]" : !array<2 x i4>
  %10 = const 0x3 : i4
  %11 = const 0xc : i4
  write_port %9, %0, %2, %7, %3, %10 prio 0
  write_port %9, %0, %2, %8, %3, %11 prio 1
  %12 = input "ra" : i1
  %13 = read_port %9, %12 : i4 anchor 0
  output "q4" %13
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "we" : i1
# CHECK-NEXT:   %2 = input "a" : i1
# CHECK-NEXT:   %3 = input "d" : i4
# CHECK-NEXT:   %4 = input "be" : i2
# CHECK-NEXT:   %5 = input "ra" : i1
# CHECK-NEXT:   output "q4" %35
# CHECK-NEXT:   %6 = extract %4, 0 : i1
# CHECK-NEXT:   %7 = extract %4, 1 : i1
# CHECK-NEXT:   %8 = and %1, %6 : i1
# CHECK-NEXT:   %9 = and %1, %7 : i1
# CHECK-NEXT:   %10 = const 0x3 : i4
# CHECK-NEXT:   %11 = const 0xc : i4
# CHECK-NEXT:   %12 = extract %3, 0 : i2
# CHECK-NEXT:   %13 = extract %3, 2 : i2
# CHECK-NEXT:   %14 = reg "m4[0][3:0]" %0, %45 en %52 : i4
# CHECK-NEXT:   %15 = reg "m4[1][3:0]" %0, %49 en %55 : i4
# CHECK-NEXT:   %16 = extract %14, 2 : i2
# CHECK-NEXT:   %17 = concat %16, %12 : i4
# CHECK-NEXT:   %18 = const 0x0 : i1
# CHECK-NEXT:   %19 = icmp eq %2, %18 : i1
# CHECK-NEXT:   %20 = mux %19, %17, %14 : i4
# CHECK-NEXT:   %21 = extract %15, 2 : i2
# CHECK-NEXT:   %22 = concat %21, %12 : i4
# CHECK-NEXT:   %23 = const 0x1 : i1
# CHECK-NEXT:   %24 = icmp eq %2, %23 : i1
# CHECK-NEXT:   %25 = mux %24, %22, %15 : i4
# CHECK-NEXT:   %26 = mux %8, %20, %14 : i4
# CHECK-NEXT:   %27 = mux %8, %25, %15 : i4
# CHECK-NEXT:   %28 = extract %26, 0 : i2
# CHECK-NEXT:   %29 = concat %13, %28 : i4
# CHECK-NEXT:   %30 = mux %19, %29, %26 : i4
# CHECK-NEXT:   %31 = extract %27, 0 : i2
# CHECK-NEXT:   %32 = concat %13, %31 : i4
# CHECK-NEXT:   %33 = mux %24, %32, %27 : i4
# CHECK-NEXT:   %34 = array_create %14, %15 : !array<2 x i4>
# CHECK-NEXT:   %35 = array_get %34, %5 : i4 anchor 0
# CHECK-NEXT:   %36 = not %9 : i1
# CHECK-NEXT:   %37 = not %8 : i1
# CHECK-NEXT:   %38 = and %36, %37 : i1
# CHECK-NEXT:   %39 = not %9 : i1
# CHECK-NEXT:   %40 = not %8 : i1
# CHECK-NEXT:   %41 = and %39, %40 : i1
# CHECK-NEXT:   %42 = not %9 : i1
# CHECK-NEXT:   %43 = not %19 : i1
# CHECK-NEXT:   %44 = and %42, %43 : i1
# CHECK-NEXT:   %45 = mux %9, %30, %17 : i4
# CHECK-NEXT:   %46 = not %9 : i1
# CHECK-NEXT:   %47 = not %24 : i1
# CHECK-NEXT:   %48 = and %46, %47 : i1
# CHECK-NEXT:   %49 = mux %9, %33, %22 : i4
# CHECK-NEXT:   %50 = not %38 : i1
# CHECK-NEXT:   %51 = not %44 : i1
# CHECK-NEXT:   %52 = and %50, %51 : i1
# CHECK-NEXT:   %53 = not %41 : i1
# CHECK-NEXT:   %54 = not %48 : i1
# CHECK-NEXT:   %55 = and %53, %54 : i1
# CHECK-NEXT: }
