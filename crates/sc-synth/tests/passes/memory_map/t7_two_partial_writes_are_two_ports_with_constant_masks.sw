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
# CHECK-NEXT:   output "q4" %33
# CHECK-NEXT:   %6 = extract %4, 0 : i1
# CHECK-NEXT:   %7 = extract %4, 1 : i1
# CHECK-NEXT:   %8 = and %1, %6 : i1
# CHECK-NEXT:   %9 = and %1, %7 : i1
# CHECK-NEXT:   %10 = const 0x3 : i4
# CHECK-NEXT:   %11 = const 0xc : i4
# CHECK-NEXT:   %12 = extract %3, 0 : i2
# CHECK-NEXT:   %13 = extract %3, 2 : i2
# CHECK-NEXT:   %14 = reg "m4[0][3:0]" %0, %51 en %58 : i4
# CHECK-NEXT:   %15 = reg "m4[1][3:0]" %0, %53 en %63 : i4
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
# CHECK-NEXT:   %30 = extract %27, 0 : i2
# CHECK-NEXT:   %31 = concat %13, %30 : i4
# CHECK-NEXT:   %32 = array_create %14, %15 : !array<2 x i4>
# CHECK-NEXT:   %33 = array_get %32, %5 : i4 anchor 0
# CHECK-NEXT:   %34 = not %9 : i1
# CHECK-NEXT:   %35 = not %8 : i1
# CHECK-NEXT:   %36 = and %34, %35 : i1
# CHECK-NEXT:   %37 = and %34, %35 : i1
# CHECK-NEXT:   %38 = not %19 : i1
# CHECK-NEXT:   %39 = and %34, %38 : i1
# CHECK-NEXT:   %40 = not %24 : i1
# CHECK-NEXT:   %41 = and %34, %40 : i1
# CHECK-NEXT:   %42 = and %38, %35 : i1
# CHECK-NEXT:   %43 = and %40, %35 : i1
# CHECK-NEXT:   %44 = and %9, %42 : i1
# CHECK-NEXT:   %45 = and %9, %43 : i1
# CHECK-NEXT:   %46 = and %38, %38 : i1
# CHECK-NEXT:   %47 = mux %19, %29, %17 : i4
# CHECK-NEXT:   %48 = and %40, %40 : i1
# CHECK-NEXT:   %49 = mux %24, %31, %22 : i4
# CHECK-NEXT:   %50 = and %9, %46 : i1
# CHECK-NEXT:   %51 = mux %9, %47, %17 : i4
# CHECK-NEXT:   %52 = and %9, %48 : i1
# CHECK-NEXT:   %53 = mux %9, %49, %22 : i4
# CHECK-NEXT:   %54 = not %36 : i1
# CHECK-NEXT:   %55 = not %39 : i1
# CHECK-NEXT:   %56 = not %44 : i1
# CHECK-NEXT:   %57 = not %50 : i1
# CHECK-NEXT:   %58 = and %54, %55, %56, %57 : i1
# CHECK-NEXT:   %59 = not %37 : i1
# CHECK-NEXT:   %60 = not %41 : i1
# CHECK-NEXT:   %61 = not %45 : i1
# CHECK-NEXT:   %62 = not %52 : i1
# CHECK-NEXT:   %63 = and %59, %60, %61, %62 : i1
# CHECK-NEXT: }
