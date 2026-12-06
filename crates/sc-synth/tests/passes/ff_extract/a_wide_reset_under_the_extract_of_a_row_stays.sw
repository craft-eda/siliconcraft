# RUN: word(ff_extract)
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "rst" : i1
  %2 = input "a" : i2
  %3 = input "x" : i2
  %4 = input "c" : i1
  %5 = const 0x0 : i4
  %6 = const 0x0 : i2
  %7 = const 0x1 : i2
  %8 = icmp eq %2, %6 : i1
  %9 = icmp eq %2, %7 : i1
  %10 = or %8, %9 : i1
  %11 = not %10 : i1
  %12 = concat %11, %9, %8 : i3
  %13 = mux %4, %3, %20 : i2
  %14 = concat %3, %13 : i4
  %15 = concat %13, %3 : i4
  %16 = concat %3, %20 : i4
  %17 = onehot_mux %12, %14, %15, %16 : i4
  %18 = mux %1, %5, %17 : i4
  %19 = extract %18, 0 : i2
  %20 = reg "q[1:0]" %0, %19 : i2
  output "q" %20
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "rst" : i1
# CHECK-NEXT:   %2 = input "a" : i2
# CHECK-NEXT:   %3 = input "x" : i2
# CHECK-NEXT:   %4 = input "c" : i1
# CHECK-NEXT:   %5 = const 0x0 : i4
# CHECK-NEXT:   %6 = const 0x0 : i2
# CHECK-NEXT:   %7 = const 0x1 : i2
# CHECK-NEXT:   %8 = icmp eq %2, %6 : i1
# CHECK-NEXT:   %9 = icmp eq %2, %7 : i1
# CHECK-NEXT:   %10 = or %8, %9 : i1
# CHECK-NEXT:   %11 = not %10 : i1
# CHECK-NEXT:   %12 = concat %11, %9, %8 : i3
# CHECK-NEXT:   %13 = mux %4, %3, %20 : i2
# CHECK-NEXT:   %14 = concat %3, %13 : i4
# CHECK-NEXT:   %15 = concat %13, %3 : i4
# CHECK-NEXT:   %16 = concat %3, %20 : i4
# CHECK-NEXT:   %17 = onehot_mux %12, %14, %15, %16 : i4
# CHECK-NEXT:   %18 = mux %1, %5, %17 : i4
# CHECK-NEXT:   %19 = extract %18, 0 : i2
# CHECK-NEXT:   %20 = reg "q[1:0]" %0, %19 : i2
# CHECK-NEXT:   output "q" %20
# CHECK-NEXT: }
