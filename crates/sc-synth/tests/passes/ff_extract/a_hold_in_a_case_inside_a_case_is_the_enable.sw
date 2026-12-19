# RUN: word(ff_extract)
# MUTATE: ff_extract.nested_no_descend
# MUTATE: ff_extract.onehot_cond_flip
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "o" : i2
  %2 = input "i" : i2
  %3 = input "r" : i1
  %4 = input "x" : i4
  %5 = input "y" : i4
  %6 = input "w" : i4
  %7 = input "v" : i4
  %8 = const 0x0 : i2
  %9 = const 0x1 : i2
  %10 = icmp eq %2, %8 : i1
  %11 = icmp eq %2, %9 : i1
  %12 = or %10, %11 : i1
  %13 = not %12 : i1
  %14 = concat %13, %11, %10 : i3
  %15 = mux %3, %5, %23 : i4
  %16 = onehot_mux %14, %4, %15, %23 : i4
  %17 = icmp eq %1, %8 : i1
  %18 = icmp eq %1, %9 : i1
  %19 = or %17, %18 : i1
  %20 = not %19 : i1
  %21 = concat %20, %18, %17 : i3
  %22 = onehot_mux %21, %16, %6, %7 : i4
  %23 = reg "q[3:0]" %0, %22 : i4
  output "q" %23
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "o" : i2
# CHECK-NEXT:   %2 = input "i" : i2
# CHECK-NEXT:   %3 = input "r" : i1
# CHECK-NEXT:   %4 = input "x" : i4
# CHECK-NEXT:   %5 = input "y" : i4
# CHECK-NEXT:   %6 = input "w" : i4
# CHECK-NEXT:   %7 = input "v" : i4
# CHECK-NEXT:   %8 = const 0x0 : i2
# CHECK-NEXT:   %9 = const 0x1 : i2
# CHECK-NEXT:   %10 = icmp eq %2, %8 : i1
# CHECK-NEXT:   %11 = icmp eq %2, %9 : i1
# CHECK-NEXT:   %12 = or %10, %11 : i1
# CHECK-NEXT:   %13 = not %12 : i1
# CHECK-NEXT:   %14 = icmp eq %1, %8 : i1
# CHECK-NEXT:   %15 = icmp eq %1, %9 : i1
# CHECK-NEXT:   %16 = or %14, %15 : i1
# CHECK-NEXT:   %17 = not %16 : i1
# CHECK-NEXT:   %18 = reg "q[3:0]" %0, %26 en %27 : i4
# CHECK-NEXT:   output "q" %18
# CHECK-NEXT:   %19 = not %3 : i1
# CHECK-NEXT:   %20 = and %11, %19 : i1
# CHECK-NEXT:   %21 = or %13, %20 : i1
# CHECK-NEXT:   %22 = concat %11, %10 : i2
# CHECK-NEXT:   %23 = onehot_mux %22, %4, %5 : i4
# CHECK-NEXT:   %24 = and %14, %21 : i1
# CHECK-NEXT:   %25 = concat %17, %15, %14 : i3
# CHECK-NEXT:   %26 = onehot_mux %25, %23, %6, %7 : i4
# CHECK-NEXT:   %27 = not %24 : i1
# CHECK-NEXT: }
