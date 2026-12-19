# RUN: word(ff_extract)
# MUTATE: ff_extract.nested_narrow
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "o" : i2
  %2 = input "i" : i2
  %3 = input "r" : i1
  %4 = input "x" : i3
  %5 = input "y" : i3
  %6 = input "w" : i3
  %7 = input "v" : i3
  %8 = const 0x0 : i2
  %9 = const 0x1 : i2
  %10 = icmp eq %2, %8 : i1
  %11 = icmp eq %2, %9 : i1
  %12 = or %10, %11 : i1
  %13 = not %12 : i1
  %14 = concat %13, %11, %10 : i3
  %15 = mux %3, %5, %23 : i3
  %16 = onehot_mux %14, %4, %15, %23 : i3
  %17 = icmp eq %1, %8 : i1
  %18 = icmp eq %1, %9 : i1
  %19 = or %17, %18 : i1
  %20 = not %19 : i1
  %21 = concat %20, %18, %17 : i3
  %22 = onehot_mux %21, %16, %6, %7 : i3
  %23 = reg "q[2:0]" %0, %22 : i3
  output "q" %23
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "o" : i2
# CHECK-NEXT:   %2 = input "i" : i2
# CHECK-NEXT:   %3 = input "r" : i1
# CHECK-NEXT:   %4 = input "x" : i3
# CHECK-NEXT:   %5 = input "y" : i3
# CHECK-NEXT:   %6 = input "w" : i3
# CHECK-NEXT:   %7 = input "v" : i3
# CHECK-NEXT:   %8 = const 0x0 : i2
# CHECK-NEXT:   %9 = const 0x1 : i2
# CHECK-NEXT:   %10 = icmp eq %2, %8 : i1
# CHECK-NEXT:   %11 = icmp eq %2, %9 : i1
# CHECK-NEXT:   %12 = or %10, %11 : i1
# CHECK-NEXT:   %13 = not %12 : i1
# CHECK-NEXT:   %14 = concat %13, %11, %10 : i3
# CHECK-NEXT:   %15 = mux %3, %5, %23 : i3
# CHECK-NEXT:   %16 = onehot_mux %14, %4, %15, %23 : i3
# CHECK-NEXT:   %17 = icmp eq %1, %8 : i1
# CHECK-NEXT:   %18 = icmp eq %1, %9 : i1
# CHECK-NEXT:   %19 = or %17, %18 : i1
# CHECK-NEXT:   %20 = not %19 : i1
# CHECK-NEXT:   %21 = concat %20, %18, %17 : i3
# CHECK-NEXT:   %22 = onehot_mux %21, %16, %6, %7 : i3
# CHECK-NEXT:   %23 = reg "q[2:0]" %0, %22 : i3
# CHECK-NEXT:   output "q" %23
# CHECK-NEXT: }
