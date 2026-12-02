# RUN: word(expand_array_get)
sc.word 1
module "top" {
  %0 = input "e0" : i4
  %1 = input "e1" : i4
  %2 = input "e2" : i4
  %3 = input "e3" : i4
  %4 = input "e4" : i4
  %5 = input "e5" : i4
  %6 = input "e6" : i4
  %7 = input "e7" : i4
  %8 = array_create %0, %1, %2, %3, %4, %5, %6, %7 : !array<8 x i4>
  %9 = input "i" : i2
  %10 = array_get %8, %9 : i4 anchor 0
  output "o" %10
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "e0" : i4
# CHECK-NEXT:   %1 = input "e1" : i4
# CHECK-NEXT:   %2 = input "e2" : i4
# CHECK-NEXT:   %3 = input "e3" : i4
# CHECK-NEXT:   %4 = input "e4" : i4
# CHECK-NEXT:   %5 = input "e5" : i4
# CHECK-NEXT:   %6 = input "e6" : i4
# CHECK-NEXT:   %7 = input "e7" : i4
# CHECK-NEXT:   %8 = input "i" : i2
# CHECK-NEXT:   output "o" %25
# CHECK-NEXT:   %9 = const 0x0 : i2
# CHECK-NEXT:   %10 = icmp eq %8, %9 : i1
# CHECK-NEXT:   %11 = sext %10 : i4
# CHECK-NEXT:   %12 = and %11, %0 : i4
# CHECK-NEXT:   %13 = const 0x1 : i2
# CHECK-NEXT:   %14 = icmp eq %8, %13 : i1
# CHECK-NEXT:   %15 = sext %14 : i4
# CHECK-NEXT:   %16 = and %15, %1 : i4
# CHECK-NEXT:   %17 = const 0x2 : i2
# CHECK-NEXT:   %18 = icmp eq %8, %17 : i1
# CHECK-NEXT:   %19 = sext %18 : i4
# CHECK-NEXT:   %20 = and %19, %2 : i4
# CHECK-NEXT:   %21 = const 0x3 : i2
# CHECK-NEXT:   %22 = icmp eq %8, %21 : i1
# CHECK-NEXT:   %23 = sext %22 : i4
# CHECK-NEXT:   %24 = and %23, %3 : i4
# CHECK-NEXT:   %25 = or %12, %16, %20, %24 : i4
# CHECK-NEXT: }
