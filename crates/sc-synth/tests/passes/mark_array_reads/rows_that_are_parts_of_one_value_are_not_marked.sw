# RUN: word(mark_array_reads)
# MUTATE: mark_array_reads.mark_shared_rows
sc.word 1
module "top" {
  %0 = input "v" : i15
  %1 = extract %0, 0 : i1
  %2 = extract %0, 1 : i1
  %3 = extract %0, 2 : i1
  %4 = extract %0, 3 : i1
  %5 = extract %0, 4 : i1
  %6 = extract %0, 5 : i1
  %7 = extract %0, 6 : i1
  %8 = extract %0, 7 : i1
  %9 = extract %0, 8 : i1
  %10 = extract %0, 9 : i1
  %11 = extract %0, 10 : i1
  %12 = extract %0, 11 : i1
  %13 = extract %0, 12 : i1
  %14 = extract %0, 13 : i1
  %15 = extract %0, 14 : i1
  %16 = input "i" : i4
  %17 = const 0x0 : i1
  %18 = const 0x0 : i4
  %19 = icmp eq %16, %18 : i1
  %20 = const 0x1 : i4
  %21 = icmp eq %16, %20 : i1
  %22 = const 0x2 : i4
  %23 = icmp eq %16, %22 : i1
  %24 = const 0x3 : i4
  %25 = icmp eq %16, %24 : i1
  %26 = const 0x4 : i4
  %27 = icmp eq %16, %26 : i1
  %28 = const 0x5 : i4
  %29 = icmp eq %16, %28 : i1
  %30 = const 0x6 : i4
  %31 = icmp eq %16, %30 : i1
  %32 = const 0x7 : i4
  %33 = icmp eq %16, %32 : i1
  %34 = const 0x8 : i4
  %35 = icmp eq %16, %34 : i1
  %36 = const 0x9 : i4
  %37 = icmp eq %16, %36 : i1
  %38 = const 0xa : i4
  %39 = icmp eq %16, %38 : i1
  %40 = const 0xb : i4
  %41 = icmp eq %16, %40 : i1
  %42 = const 0xc : i4
  %43 = icmp eq %16, %42 : i1
  %44 = const 0xd : i4
  %45 = icmp eq %16, %44 : i1
  %46 = const 0xe : i4
  %47 = icmp eq %16, %46 : i1
  %48 = or %19, %21, %23, %25, %27, %29, %31, %33, %35, %37, %39, %41, %43, %45, %47 : i1
  %49 = not %48 : i1
  %50 = concat %49, %47, %45, %43, %41, %39, %37, %35, %33, %31, %29, %27, %25, %23, %21, %19 : i16
  %51 = onehot_mux %50, %1, %2, %3, %4, %5, %6, %7, %8, %9, %10, %11, %12, %13, %14, %15, %17 : i1
  output "y" %51
}
# CHECK: sc.word 1
# CHECK-NOT: onehot_mux array
