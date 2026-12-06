# RUN: word(ff_extract)
# MUTATE: ff_extract.onehot_no_cond_entry
# MUTATE: ff_extract.onehot_cond_flip
# MUTATE: ff_extract.onehot_join_cond
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "a" : i2
  %2 = input "x" : i4
  %3 = input "y" : i4
  %4 = input "z" : i4
  %5 = input "c1" : i1
  %6 = input "c2" : i1
  %7 = const 0x0 : i2
  %8 = const 0x1 : i2
  %9 = const 0x2 : i2
  %10 = icmp eq %1, %7 : i1
  %11 = icmp eq %1, %8 : i1
  %12 = icmp eq %1, %9 : i1
  %13 = or %10, %11, %12 : i1
  %14 = not %13 : i1
  %15 = concat %14, %12, %11, %10 : i4
  %16 = mux %5, %2, %20 : i4
  %17 = mux %6, %3, %20 : i4
  %18 = onehot_mux %15, %16, %17, %4, %20 : i4
  %20 = reg "q[3:0]" %0, %18 : i4
  output "q" %20
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "a" : i2
# CHECK-NEXT:   %2 = input "x" : i4
# CHECK-NEXT:   %3 = input "y" : i4
# CHECK-NEXT:   %4 = input "z" : i4
# CHECK-NEXT:   %5 = input "c1" : i1
# CHECK-NEXT:   %6 = input "c2" : i1
# CHECK-NEXT:   %7 = const 0x0 : i2
# CHECK-NEXT:   %8 = const 0x1 : i2
# CHECK-NEXT:   %9 = const 0x2 : i2
# CHECK-NEXT:   %10 = icmp eq %1, %7 : i1
# CHECK-NEXT:   %11 = icmp eq %1, %8 : i1
# CHECK-NEXT:   %12 = icmp eq %1, %9 : i1
# CHECK-NEXT:   %13 = or %10, %11, %12 : i1
# CHECK-NEXT:   %14 = not %13 : i1
# CHECK-NEXT:   %15 = reg "q[3:0]" %0, %22 en %23 : i4
# CHECK-NEXT:   output "q" %15
# CHECK-NEXT:   %16 = not %6 : i1
# CHECK-NEXT:   %17 = and %11, %16 : i1
# CHECK-NEXT:   %18 = not %5 : i1
# CHECK-NEXT:   %19 = and %10, %18 : i1
# CHECK-NEXT:   %20 = or %14, %17, %19 : i1
# CHECK-NEXT:   %21 = concat %12, %11, %10 : i3
# CHECK-NEXT:   %22 = onehot_mux %21, %2, %3, %4 : i4
# CHECK-NEXT:   %23 = not %20 : i1
# CHECK-NEXT: }
