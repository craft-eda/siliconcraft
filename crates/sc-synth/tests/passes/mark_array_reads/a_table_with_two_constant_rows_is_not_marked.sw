# RUN: word(mark_array_reads)
# MUTATE: mark_array_reads.mark_constant_rows
sc.word 1
module "top" {
  %0 = const 0x0 : i1
  %1 = const 0x0 : i1
  %2 = input "d2" : i1
  %3 = input "d3" : i1
  %4 = input "d4" : i1
  %5 = input "d5" : i1
  %6 = input "d6" : i1
  %7 = input "d7" : i1
  %8 = input "d8" : i1
  %9 = input "d9" : i1
  %10 = input "d10" : i1
  %11 = input "d11" : i1
  %12 = input "d12" : i1
  %13 = input "d13" : i1
  %14 = input "d14" : i1
  %15 = input "i" : i4
  %16 = const 0x0 : i1
  %17 = const 0x0 : i4
  %18 = icmp eq %15, %17 : i1
  %19 = const 0x1 : i4
  %20 = icmp eq %15, %19 : i1
  %21 = const 0x2 : i4
  %22 = icmp eq %15, %21 : i1
  %23 = const 0x3 : i4
  %24 = icmp eq %15, %23 : i1
  %25 = const 0x4 : i4
  %26 = icmp eq %15, %25 : i1
  %27 = const 0x5 : i4
  %28 = icmp eq %15, %27 : i1
  %29 = const 0x6 : i4
  %30 = icmp eq %15, %29 : i1
  %31 = const 0x7 : i4
  %32 = icmp eq %15, %31 : i1
  %33 = const 0x8 : i4
  %34 = icmp eq %15, %33 : i1
  %35 = const 0x9 : i4
  %36 = icmp eq %15, %35 : i1
  %37 = const 0xa : i4
  %38 = icmp eq %15, %37 : i1
  %39 = const 0xb : i4
  %40 = icmp eq %15, %39 : i1
  %41 = const 0xc : i4
  %42 = icmp eq %15, %41 : i1
  %43 = const 0xd : i4
  %44 = icmp eq %15, %43 : i1
  %45 = const 0xe : i4
  %46 = icmp eq %15, %45 : i1
  %47 = or %18, %20, %22, %24, %26, %28, %30, %32, %34, %36, %38, %40, %42, %44, %46 : i1
  %48 = not %47 : i1
  %49 = concat %48, %46, %44, %42, %40, %38, %36, %34, %32, %30, %28, %26, %24, %22, %20, %18 : i16
  %50 = onehot_mux %49, %0, %1, %2, %3, %4, %5, %6, %7, %8, %9, %10, %11, %12, %13, %14, %16 : i1
  output "y" %50
}
# CHECK: sc.word 1
# CHECK-NOT: onehot_mux array
