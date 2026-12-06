# RUN: word(ff_extract,width_reduce,gvn,canonicalize,sroa,ff_extract)
# MUTATE: ff_extract.onehot_no_cond_entry
# MUTATE: ff_extract.onehot_no_window
# MUTATE: ff_extract.onehot_cond_flip
sc.word 1
module "array_reg_case" {
  %0 = input "clk" : i1
  %1 = input "sel" : i2
  %2 = input "addr_a" : i2
  %3 = input "addr_b" : i2
  %4 = input "raddr" : i2
  %5 = input "data_a" : i8
  %6 = input "data_b" : i8
  %7 = zext %4 : i34
  %8 = array_get %25, %7 : i8 anchor 0
  %9 = const 0x1 : i2
  %10 = icmp eq %1, %9 : i1
  %11 = const 0x2 : i2
  %12 = icmp eq %1, %11 : i1
  %13 = zext %2 : i34
  %14 = array_inject %25, %13, %5 : !array<4 x i8>
  %15 = bitcast %14 : i32
  %16 = zext %3 : i34
  %17 = array_inject %25, %16, %6 : !array<4 x i8>
  %18 = bitcast %17 : i32
  %19 = or %10, %12 : i1
  %20 = not %19 : i1
  %21 = concat %20, %12, %10 : i3
  %22 = or %10, %12 : i1
  %23 = onehot_mux %21, %15, %18, %15 : i32
  %24 = bitcast %23 : !array<4 x i8>
  %25 = reg "mem[3:0][7:0]" %0, %24 en %22 : !array<4 x i8>
  output "rdata" %8
}
# CHECK: sc.word 1
# CHECK-NEXT: module "array_reg_case" {
# CHECK-NEXT:   %0 = input "clk" : i1
# CHECK-NEXT:   %1 = input "sel" : i2
# CHECK-NEXT:   %2 = input "addr_a" : i2
# CHECK-NEXT:   %3 = input "addr_b" : i2
# CHECK-NEXT:   %4 = input "raddr" : i2
# CHECK-NEXT:   %5 = input "data_a" : i8
# CHECK-NEXT:   %6 = input "data_b" : i8
# CHECK-NEXT:   output "rdata" %34
# CHECK-NEXT:   %7 = zext %4 : i34
# CHECK-NEXT:   %8 = const 0x1 : i2
# CHECK-NEXT:   %9 = icmp eq %1, %8 : i1
# CHECK-NEXT:   %10 = const 0x2 : i2
# CHECK-NEXT:   %11 = icmp eq %1, %10 : i1
# CHECK-NEXT:   %12 = zext %2 : i34
# CHECK-NEXT:   %13 = zext %3 : i34
# CHECK-NEXT:   %14 = or %9, %11 : i1
# CHECK-NEXT:   %15 = not %14 : i1
# CHECK-NEXT:   %16 = or %9, %15 : i1
# CHECK-NEXT:   %17 = const 0x3 : i34
# CHECK-NEXT:   %18 = icmp eq %12, %17 : i1
# CHECK-NEXT:   %19 = const 0x2 : i34
# CHECK-NEXT:   %20 = icmp eq %12, %19 : i1
# CHECK-NEXT:   %21 = const 0x1 : i34
# CHECK-NEXT:   %22 = icmp eq %12, %21 : i1
# CHECK-NEXT:   %23 = const 0x0 : i34
# CHECK-NEXT:   %24 = icmp eq %12, %23 : i1
# CHECK-NEXT:   %25 = icmp eq %13, %17 : i1
# CHECK-NEXT:   %26 = icmp eq %13, %19 : i1
# CHECK-NEXT:   %27 = icmp eq %13, %21 : i1
# CHECK-NEXT:   %28 = icmp eq %13, %23 : i1
# CHECK-NEXT:   %29 = reg "mem[3][7:0]" %0, %41 en %61 : i8
# CHECK-NEXT:   %30 = reg "mem[2][7:0]" %0, %47 en %63 : i8
# CHECK-NEXT:   %31 = reg "mem[1][7:0]" %0, %53 en %65 : i8
# CHECK-NEXT:   %32 = reg "mem[0][7:0]" %0, %59 en %67 : i8
# CHECK-NEXT:   %33 = array_create %29, %30, %31, %32 : !array<4 x i8>
# CHECK-NEXT:   %34 = array_get %33, %7 : i8 anchor 0
# CHECK-NEXT:   %35 = not %16 : i1
# CHECK-NEXT:   %36 = not %28 : i1
# CHECK-NEXT:   %37 = and %35, %36 : i1
# CHECK-NEXT:   %38 = not %24 : i1
# CHECK-NEXT:   %39 = and %16, %38 : i1
# CHECK-NEXT:   %40 = or %37, %39 : i1
# CHECK-NEXT:   %41 = mux %16, %5, %6 : i8
# CHECK-NEXT:   %42 = not %27 : i1
# CHECK-NEXT:   %43 = and %35, %42 : i1
# CHECK-NEXT:   %44 = not %22 : i1
# CHECK-NEXT:   %45 = and %16, %44 : i1
# CHECK-NEXT:   %46 = or %43, %45 : i1
# CHECK-NEXT:   %47 = mux %16, %5, %6 : i8
# CHECK-NEXT:   %48 = not %26 : i1
# CHECK-NEXT:   %49 = and %35, %48 : i1
# CHECK-NEXT:   %50 = not %20 : i1
# CHECK-NEXT:   %51 = and %16, %50 : i1
# CHECK-NEXT:   %52 = or %49, %51 : i1
# CHECK-NEXT:   %53 = mux %16, %5, %6 : i8
# CHECK-NEXT:   %54 = not %25 : i1
# CHECK-NEXT:   %55 = and %35, %54 : i1
# CHECK-NEXT:   %56 = not %18 : i1
# CHECK-NEXT:   %57 = and %16, %56 : i1
# CHECK-NEXT:   %58 = or %55, %57 : i1
# CHECK-NEXT:   %59 = mux %16, %5, %6 : i8
# CHECK-NEXT:   %60 = not %40 : i1
# CHECK-NEXT:   %61 = and %14, %60 : i1
# CHECK-NEXT:   %62 = not %46 : i1
# CHECK-NEXT:   %63 = and %14, %62 : i1
# CHECK-NEXT:   %64 = not %52 : i1
# CHECK-NEXT:   %65 = and %14, %64 : i1
# CHECK-NEXT:   %66 = not %58 : i1
# CHECK-NEXT:   %67 = and %14, %66 : i1
# CHECK-NEXT: }
