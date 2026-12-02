# RUN: word(expand_array_get)
sc.word 1
module "top" {
  %0 = const 0xe4e4e4e4 : !array<16 x i2>
  %1 = input "i" : i4
  %2 = array_get %0, %1 : i2 anchor 0
  output "o" %2
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "i" : i4
# CHECK-NEXT:   output "o" %47
# CHECK-NEXT:   %1 = const 0x1 : i4
# CHECK-NEXT:   %2 = icmp eq %0, %1 : i1
# CHECK-NEXT:   %3 = sext %2 : i2
# CHECK-NEXT:   %4 = const 0x1 : i2
# CHECK-NEXT:   %5 = and %3, %4 : i2
# CHECK-NEXT:   %6 = const 0x2 : i4
# CHECK-NEXT:   %7 = icmp eq %0, %6 : i1
# CHECK-NEXT:   %8 = sext %7 : i2
# CHECK-NEXT:   %9 = const 0x2 : i2
# CHECK-NEXT:   %10 = and %8, %9 : i2
# CHECK-NEXT:   %11 = const 0x3 : i4
# CHECK-NEXT:   %12 = icmp eq %0, %11 : i1
# CHECK-NEXT:   %13 = sext %12 : i2
# CHECK-NEXT:   %14 = const 0x5 : i4
# CHECK-NEXT:   %15 = icmp eq %0, %14 : i1
# CHECK-NEXT:   %16 = sext %15 : i2
# CHECK-NEXT:   %17 = and %16, %4 : i2
# CHECK-NEXT:   %18 = const 0x6 : i4
# CHECK-NEXT:   %19 = icmp eq %0, %18 : i1
# CHECK-NEXT:   %20 = sext %19 : i2
# CHECK-NEXT:   %21 = and %20, %9 : i2
# CHECK-NEXT:   %22 = const 0x7 : i4
# CHECK-NEXT:   %23 = icmp eq %0, %22 : i1
# CHECK-NEXT:   %24 = sext %23 : i2
# CHECK-NEXT:   %25 = const 0x9 : i4
# CHECK-NEXT:   %26 = icmp eq %0, %25 : i1
# CHECK-NEXT:   %27 = sext %26 : i2
# CHECK-NEXT:   %28 = and %27, %4 : i2
# CHECK-NEXT:   %29 = const 0xa : i4
# CHECK-NEXT:   %30 = icmp eq %0, %29 : i1
# CHECK-NEXT:   %31 = sext %30 : i2
# CHECK-NEXT:   %32 = and %31, %9 : i2
# CHECK-NEXT:   %33 = const 0xb : i4
# CHECK-NEXT:   %34 = icmp eq %0, %33 : i1
# CHECK-NEXT:   %35 = sext %34 : i2
# CHECK-NEXT:   %36 = const 0xd : i4
# CHECK-NEXT:   %37 = icmp eq %0, %36 : i1
# CHECK-NEXT:   %38 = sext %37 : i2
# CHECK-NEXT:   %39 = and %38, %4 : i2
# CHECK-NEXT:   %40 = const 0xe : i4
# CHECK-NEXT:   %41 = icmp eq %0, %40 : i1
# CHECK-NEXT:   %42 = sext %41 : i2
# CHECK-NEXT:   %43 = and %42, %9 : i2
# CHECK-NEXT:   %44 = const 0xf : i4
# CHECK-NEXT:   %45 = icmp eq %0, %44 : i1
# CHECK-NEXT:   %46 = sext %45 : i2
# CHECK-NEXT:   %47 = or %5, %10, %13, %17, %21, %24, %28, %32, %35, %39, %43, %46 : i2
# CHECK-NEXT: }
