# RUN: word(memory_map)
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "we" : i1
  %2 = input "wa" : i2
  %3 = input "ra" : i2
  %4 = input "wd" : i2
  %5 = memory "mem[0:3][1:0]" : !array<4 x i2>
  %6 = const 0x3 : i2
  write_port %5, %0, %2, %1, %4, %6 prio 0
  %7 = read_port %5, %3 : i2 anchor 0
  %8 = icmp eq %2, %3 : i1
  %9 = and %1, %8 : i1
  %10 = mux %9, %4, %7 : i2
  output "qb" %10
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "we" : i1
# CHECK-NEXT:   %2 = input "wa" : i2
# CHECK-NEXT:   %3 = input "ra" : i2
# CHECK-NEXT:   %4 = input "wd" : i2
# CHECK-NEXT:   output "qb" %9
# CHECK-NEXT:   %5 = const 0x3 : i2
# CHECK-NEXT:   %6 = icmp eq %2, %3 : i1
# CHECK-NEXT:   %7 = and %1, %6 : i1
# CHECK-NEXT:   %8 = array_get %10, %3 : i2 anchor 0
# CHECK-NEXT:   %9 = mux %7, %4, %8 : i2
# CHECK-NEXT:   %10 = reg "mem[0:3][1:0]" %0, %12 : !array<4 x i2>
# CHECK-NEXT:   %11 = array_inject %10, %2, %4 : !array<4 x i2>
# CHECK-NEXT:   %12 = mux %1, %11, %10 : !array<4 x i2>
# CHECK-NEXT: }
