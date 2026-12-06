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
# CHECK: %29 = reg "mem[3][7:0]" %0, %41 en %64 : i8
# CHECK-NEXT: %30 = reg "mem[2][7:0]" %0, %48 en %66 : i8
# CHECK-NEXT: %31 = reg "mem[1][7:0]" %0, %55 en %68 : i8
# CHECK-NEXT: %32 = reg "mem[0][7:0]" %0, %62 en %70 : i8
# CHECK: %36 = not %28 : i1
# CHECK-NEXT: %37 = and %35, %36 : i1
# CHECK-NEXT: %38 = not %24 : i1
# CHECK-NEXT: %39 = and %16, %38 : i1
# CHECK-NEXT: %40 = or %37, %39 : i1
# CHECK-NEXT: %41 = mux %16, %5, %6 : i8
# CHECK: %63 = not %40 : i1
# CHECK-NEXT: %64 = and %14, %63 : i1
