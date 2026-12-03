# RUN: word(memory_map)
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "we" : i1
  %2 = input "a" : i1
  %3 = input "d" : i2
  %4 = input "k" : i2
  %5 = memory "m[0:1][1:0]" : !array<2 x i2>
  %6 = memory "n[0:1][0:0]" : !array<2 x i1>
  %7 = read_port %6, %2 : i1
  %8 = read_port %5, %7 : i2
  %9 = extract %8, 0 : i1
  write_port %5, %0, %7, %1, %3, %4 prio 0
  write_port %5, %0, %9, %1, %8, %4 prio 1
  write_port %6, %0, %9, %1, %7, %7 prio 0
  output "q" %8
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "we" : i1
# CHECK-NEXT:   %2 = input "a" : i1
# CHECK-NEXT:   %3 = input "d" : i2
# CHECK-NEXT:   %4 = input "k" : i2
# CHECK-NEXT:   output "q" %6
# CHECK-NEXT:   %5 = array_get %23, %2 : i1
# CHECK-NEXT:   %6 = array_get %8, %5 : i2
# CHECK-NEXT:   %7 = extract %6, 0 : i1
# CHECK-NEXT:   %8 = reg "m[0:1][1:0]" %0, %22 : !array<2 x i2>
# CHECK-NEXT:   %9 = array_get %8, %5 : i2
# CHECK-NEXT:   %10 = and %3, %4 : i2
# CHECK-NEXT:   %11 = not %4 : i2
# CHECK-NEXT:   %12 = and %9, %11 : i2
# CHECK-NEXT:   %13 = or %10, %12 : i2
# CHECK-NEXT:   %14 = array_inject %8, %5, %13 : !array<2 x i2>
# CHECK-NEXT:   %15 = mux %1, %14, %8 : !array<2 x i2>
# CHECK-NEXT:   %16 = array_get %15, %7 : i2
# CHECK-NEXT:   %17 = and %6, %4 : i2
# CHECK-NEXT:   %18 = not %4 : i2
# CHECK-NEXT:   %19 = and %16, %18 : i2
# CHECK-NEXT:   %20 = or %17, %19 : i2
# CHECK-NEXT:   %21 = array_inject %15, %7, %20 : !array<2 x i2>
# CHECK-NEXT:   %22 = mux %1, %21, %15 : !array<2 x i2>
# CHECK-NEXT:   %23 = reg "n[0:1][0:0]" %0, %30 : !array<2 x i1>
# CHECK-NEXT:   %24 = array_get %23, %7 : i1
# CHECK-NEXT:   %25 = and %5, %5 : i1
# CHECK-NEXT:   %26 = not %5 : i1
# CHECK-NEXT:   %27 = and %24, %26 : i1
# CHECK-NEXT:   %28 = or %25, %27 : i1
# CHECK-NEXT:   %29 = array_inject %23, %7, %28 : !array<2 x i1>
# CHECK-NEXT:   %30 = mux %1, %29, %23 : !array<2 x i1>
# CHECK-NEXT: }
