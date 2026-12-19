# RUN: word(mark_array_reads)
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = const 0x0 : i4
  %2 = add %0, %1 : i4
  %3 = const 0x1 : i4
  %4 = add %0, %3 : i4
  %5 = const 0x2 : i4
  %6 = add %0, %5 : i4
  %7 = const 0x3 : i4
  %8 = add %0, %7 : i4
  %9 = const 0x4 : i4
  %10 = add %0, %9 : i4
  %11 = const 0x5 : i4
  %12 = add %0, %11 : i4
  %13 = const 0x6 : i4
  %14 = add %0, %13 : i4
  %15 = const 0x7 : i4
  %16 = add %0, %15 : i4
  %17 = const 0x8 : i4
  %18 = add %0, %17 : i4
  %19 = const 0x9 : i4
  %20 = add %0, %19 : i4
  %21 = const 0xa : i4
  %22 = add %0, %21 : i4
  %23 = const 0xb : i4
  %24 = add %0, %23 : i4
  %25 = const 0xc : i4
  %26 = add %0, %25 : i4
  %27 = const 0xd : i4
  %28 = add %0, %27 : i4
  %29 = const 0xe : i4
  %30 = add %0, %29 : i4
  %31 = input "i" : i4
  %32 = const 0x0 : i4
  %33 = const 0x0 : i4
  %34 = icmp eq %31, %33 : i1
  %35 = const 0x1 : i4
  %36 = icmp eq %31, %35 : i1
  %37 = const 0x2 : i4
  %38 = icmp eq %31, %37 : i1
  %39 = const 0x3 : i4
  %40 = icmp eq %31, %39 : i1
  %41 = const 0x4 : i4
  %42 = icmp eq %31, %41 : i1
  %43 = const 0x5 : i4
  %44 = icmp eq %31, %43 : i1
  %45 = const 0x6 : i4
  %46 = icmp eq %31, %45 : i1
  %47 = const 0x7 : i4
  %48 = icmp eq %31, %47 : i1
  %49 = const 0x8 : i4
  %50 = icmp eq %31, %49 : i1
  %51 = const 0x9 : i4
  %52 = icmp eq %31, %51 : i1
  %53 = const 0xa : i4
  %54 = icmp eq %31, %53 : i1
  %55 = const 0xb : i4
  %56 = icmp eq %31, %55 : i1
  %57 = const 0xc : i4
  %58 = icmp eq %31, %57 : i1
  %59 = const 0xd : i4
  %60 = icmp eq %31, %59 : i1
  %61 = const 0xe : i4
  %62 = icmp eq %31, %61 : i1
  %63 = or %34, %36, %38, %40, %42, %44, %46, %48, %50, %52, %54, %56, %58, %60, %62 : i1
  %64 = not %63 : i1
  %65 = concat %64, %62, %60, %58, %56, %54, %52, %50, %48, %46, %44, %42, %40, %38, %36, %34 : i16
  %66 = onehot_mux %65, %2, %4, %6, %8, %10, %12, %14, %16, %18, %20, %22, %24, %26, %28, %30, %32 : i4
  output "y" %66
}
# CHECK: sc.word 1
# CHECK-NOT: onehot_mux array
