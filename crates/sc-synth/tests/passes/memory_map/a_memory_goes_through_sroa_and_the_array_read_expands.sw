# RUN: word(memory_map, sroa, expand_array_get)
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "we" : i1
  %2 = input "a" : i2
  %3 = input "d" : i2
  %4 = memory "m[0:3][1:0]" : !array<4 x i2>
  %5 = const 0x3 : i2
  write_port %4, %0, %2, %1, %3, %5 prio 0
  %6 = input "ra" : i2
  %7 = read_port %4, %6 : i2 anchor 0
  output "o" %7
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "we" : i1
# CHECK-NEXT:   %2 = input "a" : i2
# CHECK-NEXT:   %3 = input "d" : i2
# CHECK-NEXT:   %4 = input "ra" : i2
# CHECK-NEXT:   output "o" %30
# CHECK-NEXT:   %5 = const 0x3 : i2
# CHECK-NEXT:   %6 = reg "m[0][1:0]" %0, %22 : i2
# CHECK-NEXT:   %7 = reg "m[1][1:0]" %0, %23 : i2
# CHECK-NEXT:   %8 = reg "m[2][1:0]" %0, %24 : i2
# CHECK-NEXT:   %9 = reg "m[3][1:0]" %0, %25 : i2
# CHECK-NEXT:   %10 = const 0x0 : i2
# CHECK-NEXT:   %11 = icmp eq %2, %10 : i1
# CHECK-NEXT:   %12 = mux %11, %3, %6 : i2
# CHECK-NEXT:   %13 = const 0x1 : i2
# CHECK-NEXT:   %14 = icmp eq %2, %13 : i1
# CHECK-NEXT:   %15 = mux %14, %3, %7 : i2
# CHECK-NEXT:   %16 = const 0x2 : i2
# CHECK-NEXT:   %17 = icmp eq %2, %16 : i1
# CHECK-NEXT:   %18 = mux %17, %3, %8 : i2
# CHECK-NEXT:   %19 = const 0x3 : i2
# CHECK-NEXT:   %20 = icmp eq %2, %19 : i1
# CHECK-NEXT:   %21 = mux %20, %3, %9 : i2
# CHECK-NEXT:   %22 = mux %1, %12, %6 : i2
# CHECK-NEXT:   %23 = mux %1, %15, %7 : i2
# CHECK-NEXT:   %24 = mux %1, %18, %8 : i2
# CHECK-NEXT:   %25 = mux %1, %21, %9 : i2
# CHECK-NEXT:   %26 = extract %4, 1 : i1
# CHECK-NEXT:   %27 = extract %4, 0 : i1
# CHECK-NEXT:   %28 = mux %27, %9, %8 : i2
# CHECK-NEXT:   %29 = mux %27, %7, %6 : i2
# CHECK-NEXT:   %30 = mux %26, %28, %29 : i2
# CHECK-NEXT: }
