# RUN: word(memory_map)
# MUTATE: memory_map.read_other_memory
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "we" : i1
  %2 = input "a" : i1
  %3 = input "d" : i2
  %4 = input "k" : i2
  %5 = memory "m[0:1][1:0]" : !array<2 x i2>
  %6 = memory "n[0:1][1:0]" : !array<2 x i2>
  %7 = read_port %6, %2 : i2
  %8 = extract %7, 0 : i1
  %9 = read_port %5, %8 : i2
  write_port %5, %0, %2, %1, %3, %4 prio 0
  write_port %6, %0, %2, %1, %3, %4 prio 0
  output "q" %9
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "we" : i1
# CHECK-NEXT:   %2 = input "a" : i1
# CHECK-NEXT:   %3 = input "d" : i2
# CHECK-NEXT:   %4 = input "k" : i2
# CHECK-NEXT:   output "q" %15
# CHECK-NEXT:   %5 = array_get %16, %2 : i2
# CHECK-NEXT:   %6 = extract %5, 0 : i1
# CHECK-NEXT:   %7 = reg "m[0:1][1:0]" %0, %14 : !array<2 x i2>
# CHECK-NEXT:   %8 = array_get %7, %2 : i2
# CHECK-NEXT:   %9 = and %3, %4 : i2
# CHECK-NEXT:   %10 = not %4 : i2
# CHECK-NEXT:   %11 = and %8, %10 : i2
# CHECK-NEXT:   %12 = or %9, %11 : i2
# CHECK-NEXT:   %13 = array_inject %7, %2, %12 : !array<2 x i2>
# CHECK-NEXT:   %14 = mux %1, %13, %7 : !array<2 x i2>
# CHECK-NEXT:   %15 = array_get %7, %6 : i2
# CHECK-NEXT:   %16 = reg "n[0:1][1:0]" %0, %23 : !array<2 x i2>
# CHECK-NEXT:   %17 = array_get %16, %2 : i2
# CHECK-NEXT:   %18 = and %3, %4 : i2
# CHECK-NEXT:   %19 = not %4 : i2
# CHECK-NEXT:   %20 = and %17, %19 : i2
# CHECK-NEXT:   %21 = or %18, %20 : i2
# CHECK-NEXT:   %22 = array_inject %16, %2, %21 : !array<2 x i2>
# CHECK-NEXT:   %23 = mux %1, %22, %16 : !array<2 x i2>
# CHECK-NEXT: }
