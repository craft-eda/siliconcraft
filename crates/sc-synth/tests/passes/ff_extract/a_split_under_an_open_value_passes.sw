# RUN: word(ff_extract)
# MUTATE: ff_extract.onehot_no_assumptions
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "c" : i1
  %2 = input "in" : i2
  %3 = dontcare : i2
  %4 = mux %1, %2, %3 : i2
  %5 = input "x" : i4
  %6 = const 0x0 : i2
  %7 = const 0x1 : i2
  %8 = const 0x2 : i2
  %9 = icmp eq %4, %6 : i1
  %10 = icmp eq %4, %7 : i1
  %11 = icmp eq %4, %8 : i1
  %12 = or %9, %10, %11 : i1
  %13 = not %12 : i1
  %14 = not %10 : i1
  %15 = not %11 : i1
  %16 = and %14, %15 : i1
  %17 = concat %13, %9 : i2
  %18 = onehot_mux %17, %5, %19 : i4
  %19 = reg "q[3:0]" %0, %18 en %16 : i4
  output "q" %19
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "c" : i1
# CHECK-NEXT:   %2 = input "in" : i2
# CHECK-NEXT:   %3 = dontcare : i2
# CHECK-NEXT:   %4 = mux %1, %2, %3 : i2
# CHECK-NEXT:   %5 = input "x" : i4
# CHECK-NEXT:   %6 = const 0x0 : i2
# CHECK-NEXT:   %7 = const 0x1 : i2
# CHECK-NEXT:   %8 = const 0x2 : i2
# CHECK-NEXT:   %9 = icmp eq %4, %6 : i1
# CHECK-NEXT:   %10 = icmp eq %4, %7 : i1
# CHECK-NEXT:   %11 = icmp eq %4, %8 : i1
# CHECK-NEXT:   %12 = or %9, %10, %11 : i1
# CHECK-NEXT:   %13 = not %12 : i1
# CHECK-NEXT:   %14 = not %10 : i1
# CHECK-NEXT:   %15 = not %11 : i1
# CHECK-NEXT:   %16 = and %14, %15 : i1
# CHECK-NEXT:   %17 = reg "q[3:0]" %0, %5 en %19 : i4
# CHECK-NEXT:   output "q" %17
# CHECK-NEXT:   %18 = not %13 : i1
# CHECK-NEXT:   %19 = and %16, %18 : i1
# CHECK-NEXT: }
