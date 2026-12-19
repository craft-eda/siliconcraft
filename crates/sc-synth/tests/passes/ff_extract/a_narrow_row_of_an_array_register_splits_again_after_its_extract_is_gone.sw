# RUN: word(ff_extract)
# MUTATE: ff_extract.onehot_row_forgotten
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "a" : i2
  %2 = input "c" : i1
  %3 = input "d" : i1
  %4 = input "y" : i2
  %5 = input "z" : i2
  %6 = input "w" : i2
  %7 = const 0x0 : i2
  %8 = const 0x1 : i2
  %9 = icmp eq %1, %7 : i1
  %10 = icmp eq %1, %8 : i1
  %11 = or %9, %10 : i1
  %12 = not %11 : i1
  %13 = concat %12, %10, %9 : i3
  %14 = mux %3, %4, %22 : i2
  %15 = mux %2, %14, %22 : i2
  %16 = concat %5, %15 : i4
  %17 = concat %6, %5 : i4
  %18 = concat %5, %6 : i4
  %19 = onehot_mux %13, %16, %17, %18 : i4
  %20 = extract %19, 0 : i2
  %21 = extract %19, 2 : i2
  %22 = reg "m[0][1:0]" %0, %20 : i2
  %23 = reg "m[1][1:0]" %0, %21 : i2
  output "r0" %22
  output "r1" %23
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "a" : i2
# CHECK-NEXT:   %2 = input "c" : i1
# CHECK-NEXT:   %3 = input "d" : i1
# CHECK-NEXT:   %4 = input "y" : i2
# CHECK-NEXT:   %5 = input "z" : i2
# CHECK-NEXT:   %6 = input "w" : i2
# CHECK-NEXT:   %7 = const 0x0 : i2
# CHECK-NEXT:   %8 = const 0x1 : i2
# CHECK-NEXT:   %9 = icmp eq %1, %7 : i1
# CHECK-NEXT:   %10 = icmp eq %1, %8 : i1
# CHECK-NEXT:   %11 = or %9, %10 : i1
# CHECK-NEXT:   %12 = not %11 : i1
# CHECK-NEXT:   %13 = concat %12, %10, %9 : i3
# CHECK-NEXT:   %14 = mux %3, %4, %21 : i2
# CHECK-NEXT:   %15 = mux %2, %14, %21 : i2
# CHECK-NEXT:   %16 = concat %5, %15 : i4
# CHECK-NEXT:   %17 = concat %6, %5 : i4
# CHECK-NEXT:   %18 = concat %5, %6 : i4
# CHECK-NEXT:   %19 = onehot_mux %13, %16, %17, %18 : i4
# CHECK-NEXT:   %20 = extract %19, 2 : i2
# CHECK-NEXT:   %21 = reg "m[0][1:0]" %0, %28 en %31 : i2
# CHECK-NEXT:   %22 = reg "m[1][1:0]" %0, %20 : i2
# CHECK-NEXT:   output "r0" %21
# CHECK-NEXT:   output "r1" %22
# CHECK-NEXT:   %23 = not %2 : i1
# CHECK-NEXT:   %24 = and %9, %23 : i1
# CHECK-NEXT:   %25 = not %3 : i1
# CHECK-NEXT:   %26 = and %9, %25 : i1
# CHECK-NEXT:   %27 = concat %12, %10, %9 : i3
# CHECK-NEXT:   %28 = onehot_mux %27, %4, %5, %6 : i2
# CHECK-NEXT:   %29 = not %24 : i1
# CHECK-NEXT:   %30 = not %26 : i1
# CHECK-NEXT:   %31 = and %29, %30 : i1
# CHECK-NEXT: }
