# RUN: word(expand_array_get)
# MUTATE: expand_array_get.drop_mark
sc.word 1
module "top" {
  %0 = input "e0" : i2
  %1 = input "e1" : i2
  %2 = input "e2" : i2
  %3 = input "e3" : i2
  %4 = input "e4" : i2
  %5 = input "e5" : i2
  %6 = input "e6" : i2
  %7 = input "e7" : i2
  %8 = input "e8" : i2
  %9 = input "e9" : i2
  %10 = input "e10" : i2
  %11 = input "e11" : i2
  %12 = input "e12" : i2
  %13 = input "e13" : i2
  %14 = input "e14" : i2
  %15 = input "e15" : i2
  %16 = array_create %0, %1, %2, %3, %4, %5, %6, %7, %8, %9, %10, %11, %12, %13, %14, %15 : !array<16 x i2>
  %17 = input "i" : i4
  %18 = array_get %16, %17 : i2 anchor 0
  output "o" %18
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "e0" : i2
# CHECK-NEXT:   %1 = input "e1" : i2
# CHECK-NEXT:   %2 = input "e2" : i2
# CHECK-NEXT:   %3 = input "e3" : i2
# CHECK-NEXT:   %4 = input "e4" : i2
# CHECK-NEXT:   %5 = input "e5" : i2
# CHECK-NEXT:   %6 = input "e6" : i2
# CHECK-NEXT:   %7 = input "e7" : i2
# CHECK-NEXT:   %8 = input "e8" : i2
# CHECK-NEXT:   %9 = input "e9" : i2
# CHECK-NEXT:   %10 = input "e10" : i2
# CHECK-NEXT:   %11 = input "e11" : i2
# CHECK-NEXT:   %12 = input "e12" : i2
# CHECK-NEXT:   %13 = input "e13" : i2
# CHECK-NEXT:   %14 = input "e14" : i2
# CHECK-NEXT:   %15 = input "e15" : i2
# CHECK-NEXT:   %16 = input "i" : i4
# CHECK-NEXT:   output "o" %50
# CHECK-NEXT:   %17 = const 0xf : i4
# CHECK-NEXT:   %18 = icmp eq %16, %17 : i1
# CHECK-NEXT:   %19 = const 0xe : i4
# CHECK-NEXT:   %20 = icmp eq %16, %19 : i1
# CHECK-NEXT:   %21 = const 0xd : i4
# CHECK-NEXT:   %22 = icmp eq %16, %21 : i1
# CHECK-NEXT:   %23 = const 0xc : i4
# CHECK-NEXT:   %24 = icmp eq %16, %23 : i1
# CHECK-NEXT:   %25 = const 0xb : i4
# CHECK-NEXT:   %26 = icmp eq %16, %25 : i1
# CHECK-NEXT:   %27 = const 0xa : i4
# CHECK-NEXT:   %28 = icmp eq %16, %27 : i1
# CHECK-NEXT:   %29 = const 0x9 : i4
# CHECK-NEXT:   %30 = icmp eq %16, %29 : i1
# CHECK-NEXT:   %31 = const 0x8 : i4
# CHECK-NEXT:   %32 = icmp eq %16, %31 : i1
# CHECK-NEXT:   %33 = const 0x7 : i4
# CHECK-NEXT:   %34 = icmp eq %16, %33 : i1
# CHECK-NEXT:   %35 = const 0x6 : i4
# CHECK-NEXT:   %36 = icmp eq %16, %35 : i1
# CHECK-NEXT:   %37 = const 0x5 : i4
# CHECK-NEXT:   %38 = icmp eq %16, %37 : i1
# CHECK-NEXT:   %39 = const 0x4 : i4
# CHECK-NEXT:   %40 = icmp eq %16, %39 : i1
# CHECK-NEXT:   %41 = const 0x3 : i4
# CHECK-NEXT:   %42 = icmp eq %16, %41 : i1
# CHECK-NEXT:   %43 = const 0x2 : i4
# CHECK-NEXT:   %44 = icmp eq %16, %43 : i1
# CHECK-NEXT:   %45 = const 0x1 : i4
# CHECK-NEXT:   %46 = icmp eq %16, %45 : i1
# CHECK-NEXT:   %47 = const 0x0 : i4
# CHECK-NEXT:   %48 = icmp eq %16, %47 : i1
# CHECK-NEXT:   %49 = concat %18, %20, %22, %24, %26, %28, %30, %32, %34, %36, %38, %40, %42, %44, %46, %48 : i16
# CHECK-NEXT:   %50 = onehot_mux array %49, %0, %1, %2, %3, %4, %5, %6, %7, %8, %9, %10, %11, %12, %13, %14, %15 : i2
# CHECK-NEXT: }
