# RUN: word(sroa,ff_extract)
# MUTATE: ff_extract.onehot_no_cond_entry
# MUTATE: ff_extract.onehot_no_window
# MUTATE: ff_extract.onehot_cond_flip
# MUTATE: ff_extract.onehot_drop_hold_bit
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "sel" : i2
  %2 = input "a" : i1
  %3 = input "b" : i1
  %4 = input "d1" : i2
  %5 = input "d2" : i2
  %6 = const 0x1 : i2
  %7 = const 0x2 : i2
  %8 = icmp eq %1, %6 : i1
  %9 = icmp eq %1, %7 : i1
  %10 = concat %9, %8 : i2
  %11 = or %8, %9 : i1
  %12 = reg "m[0:1][1:0]" %0, %19 : !array<2 x i2>
  %13 = array_inject %12, %2, %4 : !array<2 x i2>
  %14 = array_inject %12, %3, %5 : !array<2 x i2>
  %15 = bitcast %13 : i4
  %16 = bitcast %14 : i4
  %17 = onehot_mux %10, %15, %16 : i4
  %18 = bitcast %17 : !array<2 x i2>
  %19 = mux %11, %18, %12 : !array<2 x i2>
  %20 = input "ra" : i1
  %21 = array_get %12, %20 : i2 anchor 0
  output "o" %21
}
# CHECK: %18 = reg "m[0][1:0]" %0, %28 en %37 : i2
# CHECK-NEXT: %19 = reg "m[1][1:0]" %0, %35 en %39 : i2
# CHECK: %22 = not %17 : i1
# CHECK-NEXT: %23 = and %10, %22 : i1
# CHECK-NEXT: %24 = not %15 : i1
# CHECK-NEXT: %25 = and %9, %24 : i1
# CHECK-NEXT: %26 = or %23, %25 : i1
# CHECK-NEXT: %27 = concat %10, %9 : i2
# CHECK-NEXT: %28 = onehot_mux %27, %4, %5 : i2
# CHECK: %36 = not %26 : i1
# CHECK-NEXT: %37 = and %11, %36 : i1
