# RUN: word(memory_share)
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "a" : i2
  %2 = input "s" : i1
  %3 = input "d1" : i2
  %4 = input "d2" : i2
  %5 = const 0x3 : i2
  %6 = memory "m[0:3][1:0]" : !array<4 x i2>
  %7 = not %2 : i1
  %9 = input "ra" : i2
  write_port %6, %0, %1, %2, %3, %5 prio 0
  write_port %6, %0, %1, %7, %4, %5 prio 1
  %10 = read_port %6, %9 : i2
  output "o0" %10
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "a" : i2
# CHECK-NEXT:   %2 = input "s" : i1
# CHECK-NEXT:   %3 = input "d1" : i2
# CHECK-NEXT:   %4 = input "d2" : i2
# CHECK-NEXT:   %5 = input "ra" : i2
# CHECK-NEXT:   output "o0" %9
# CHECK-NEXT:   %6 = const 0x3 : i2
# CHECK-NEXT:   %7 = memory "m[0:3][1:0]" : !array<4 x i2>
# CHECK-NEXT:   %8 = not %2 : i1
# CHECK-NEXT:   %9 = read_port %7, %5 : i2
# CHECK-NEXT:   %10 = or %2, %8 : i1
# CHECK-NEXT:   %11 = mux %8, %4, %3 : i2
# CHECK-NEXT:   write_port %7, %0, %1, %10, %11, %6 prio 1
# CHECK-NEXT: }
