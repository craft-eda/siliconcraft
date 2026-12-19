# RUN: word(ff_extract)
# MUTATE: ff_extract.onehot_cond_flip
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "o" : i2
  %2 = input "i" : i4
  %3 = input "r" : i1
  %4 = input "x" : i4
  %5 = input "y" : i4
  %6 = input "w" : i4
  %7 = input "v" : i4
  %8 = const 0x0 : i2
  %9 = const 0x1 : i2
  %10 = const 0xc : i4
  %11 = const 0x4 : i4
  %12 = const 0x0 : i4
  %13 = and %2, %10 : i4
  %14 = icmp eq %13, %11 : i1
  %15 = icmp eq %2, %12 : i1
  %16 = or %14, %15 : i1
  %17 = not %16 : i1
  %18 = concat %17, %15, %14 : i3
  %19 = mux %3, %5, %27 : i4
  %20 = onehot_mux %18, %4, %19, %27 : i4
  %21 = icmp eq %1, %8 : i1
  %22 = icmp eq %1, %9 : i1
  %23 = or %21, %22 : i1
  %24 = not %23 : i1
  %25 = concat %24, %22, %21 : i3
  %26 = onehot_mux %25, %20, %6, %7 : i4
  %27 = reg "q[3:0]" %0, %26 : i4
  output "q" %27
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "o" : i2
# CHECK-NEXT:   %2 = input "i" : i4
# CHECK-NEXT:   %3 = input "r" : i1
# CHECK-NEXT:   %4 = input "x" : i4
# CHECK-NEXT:   %5 = input "y" : i4
# CHECK-NEXT:   %6 = input "w" : i4
# CHECK-NEXT:   %7 = input "v" : i4
# CHECK-NEXT:   %8 = const 0x0 : i2
# CHECK-NEXT:   %9 = const 0x1 : i2
# CHECK-NEXT:   %10 = const 0xc : i4
# CHECK-NEXT:   %11 = const 0x4 : i4
# CHECK-NEXT:   %12 = const 0x0 : i4
# CHECK-NEXT:   %13 = and %2, %10 : i4
# CHECK-NEXT:   %14 = icmp eq %13, %11 : i1
# CHECK-NEXT:   %15 = icmp eq %2, %12 : i1
# CHECK-NEXT:   %16 = or %14, %15 : i1
# CHECK-NEXT:   %17 = not %16 : i1
# CHECK-NEXT:   %18 = icmp eq %1, %8 : i1
# CHECK-NEXT:   %19 = icmp eq %1, %9 : i1
# CHECK-NEXT:   %20 = or %18, %19 : i1
# CHECK-NEXT:   %21 = not %20 : i1
# CHECK-NEXT:   %22 = reg "q[3:0]" %0, %30 en %31 : i4
# CHECK-NEXT:   output "q" %22
# CHECK-NEXT:   %23 = not %3 : i1
# CHECK-NEXT:   %24 = and %15, %23 : i1
# CHECK-NEXT:   %25 = or %17, %24 : i1
# CHECK-NEXT:   %26 = concat %15, %14 : i2
# CHECK-NEXT:   %27 = onehot_mux %26, %4, %5 : i4
# CHECK-NEXT:   %28 = and %18, %25 : i1
# CHECK-NEXT:   %29 = concat %21, %19, %18 : i3
# CHECK-NEXT:   %30 = onehot_mux %29, %27, %6, %7 : i4
# CHECK-NEXT:   %31 = not %28 : i1
# CHECK-NEXT: }
