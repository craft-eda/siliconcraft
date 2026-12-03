# RUN: word(memory_map,sroa)
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "we" : i1
  %2 = input "a" : i1
  %3 = undef : i2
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
# CHECK-NEXT:   %3 = input "ra" : i1
# CHECK-NEXT:   output "o" %18
# CHECK-NEXT:   %4 = const 0x3 : i2
# CHECK-NEXT:   %5 = reg "m[0][1:0]" %0, %15 : i2
# CHECK-NEXT:   %6 = reg "m[1][1:0]" %0, %16 : i2
# CHECK-NEXT:   %7 = undef : i2
# CHECK-NEXT:   %8 = const 0x0 : i1
# CHECK-NEXT:   %9 = icmp eq %2, %8 : i1
# CHECK-NEXT:   %10 = mux %9, %7, %5 : i2
# CHECK-NEXT:   %11 = undef : i2
# CHECK-NEXT:   %12 = const 0x1 : i1
# CHECK-NEXT:   %13 = icmp eq %2, %12 : i1
# CHECK-NEXT:   %14 = mux %13, %11, %6 : i2
# CHECK-NEXT:   %15 = mux %1, %10, %5 : i2
# CHECK-NEXT:   %16 = mux %1, %14, %6 : i2
# CHECK-NEXT:   %17 = array_create %5, %6 : !array<2 x i2>
# CHECK-NEXT:   %18 = array_get %17, %3 : i2 anchor 0
# CHECK-NEXT: }
