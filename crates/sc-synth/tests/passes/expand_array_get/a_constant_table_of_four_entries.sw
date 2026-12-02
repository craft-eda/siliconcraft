# RUN: word(expand_array_get)
sc.word 1
module "top" {
  %0 = const 0x8421 : !array<4 x i4>
  %1 = input "i" : i2
  %2 = array_get %0, %1 : i4 anchor 0
  output "o" %2
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "i" : i2
# CHECK-NEXT:   output "o" %21
# CHECK-NEXT:   %1 = const 0x0 : i2
# CHECK-NEXT:   %2 = icmp eq %0, %1 : i1
# CHECK-NEXT:   %3 = sext %2 : i4
# CHECK-NEXT:   %4 = const 0x1 : i4
# CHECK-NEXT:   %5 = and %3, %4 : i4
# CHECK-NEXT:   %6 = const 0x1 : i2
# CHECK-NEXT:   %7 = icmp eq %0, %6 : i1
# CHECK-NEXT:   %8 = sext %7 : i4
# CHECK-NEXT:   %9 = const 0x2 : i4
# CHECK-NEXT:   %10 = and %8, %9 : i4
# CHECK-NEXT:   %11 = const 0x2 : i2
# CHECK-NEXT:   %12 = icmp eq %0, %11 : i1
# CHECK-NEXT:   %13 = sext %12 : i4
# CHECK-NEXT:   %14 = const 0x4 : i4
# CHECK-NEXT:   %15 = and %13, %14 : i4
# CHECK-NEXT:   %16 = const 0x3 : i2
# CHECK-NEXT:   %17 = icmp eq %0, %16 : i1
# CHECK-NEXT:   %18 = sext %17 : i4
# CHECK-NEXT:   %19 = const 0x8 : i4
# CHECK-NEXT:   %20 = and %18, %19 : i4
# CHECK-NEXT:   %21 = or %5, %10, %15, %20 : i4
# CHECK-NEXT: }
