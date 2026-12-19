# RUN: word(mark_array_reads)
# MUTATE: mark_array_reads.mark_shared_rows
sc.word 1
module "top" {
  %0 = input "d0" : i1
  %1 = input "d1" : i1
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
  %14 = input "i" : i4
  %15 = const 0x0 : i1
  %16 = const 0x0 : i4
  %17 = icmp eq %14, %16 : i1
  %18 = const 0x1 : i4
  %19 = icmp eq %14, %18 : i1
  %20 = const 0x2 : i4
  %21 = icmp eq %14, %20 : i1
  %22 = const 0x3 : i4
  %23 = icmp eq %14, %22 : i1
  %24 = const 0x4 : i4
  %25 = icmp eq %14, %24 : i1
  %26 = const 0x5 : i4
  %27 = icmp eq %14, %26 : i1
  %28 = const 0x6 : i4
  %29 = icmp eq %14, %28 : i1
  %30 = const 0x7 : i4
  %31 = icmp eq %14, %30 : i1
  %32 = const 0x8 : i4
  %33 = icmp eq %14, %32 : i1
  %34 = const 0x9 : i4
  %35 = icmp eq %14, %34 : i1
  %36 = const 0xa : i4
  %37 = icmp eq %14, %36 : i1
  %38 = const 0xb : i4
  %39 = icmp eq %14, %38 : i1
  %40 = const 0xc : i4
  %41 = icmp eq %14, %40 : i1
  %42 = const 0xd : i4
  %43 = icmp eq %14, %42 : i1
  %44 = const 0xe : i4
  %45 = icmp eq %14, %44 : i1
  %46 = or %17, %19, %21, %23, %25, %27, %29, %31, %33, %35, %37, %39, %41, %43, %45 : i1
  %47 = not %46 : i1
  %48 = concat %47, %45, %43, %41, %39, %37, %35, %33, %31, %29, %27, %25, %23, %21, %19, %17 : i16
  %49 = onehot_mux %48, %0, %1, %2, %3, %4, %5, %6, %7, %8, %9, %10, %11, %12, %13, %2, %15 : i1
  output "y" %49
}
# CHECK: sc.word 1
# CHECK-NOT: onehot_mux array
