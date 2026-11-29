# RUN: word(canonicalize)
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = const 0x0 : i4
  %2 = const 0xf : i4
  %3 = const 0x1 : i4
  %4 = not %0 : i4
  %5 = and %0, %1 : i4
  %6 = and %0, %2 : i4
  %7 = and %0, %0 : i4
  %8 = and %0, %4 : i4
  %9 = or %0, %2 : i4
  %10 = or %0, %1 : i4
  %11 = or %0, %0 : i4
  %12 = or %0, %4 : i4
  %13 = xor %0, %1 : i4
  %14 = xor %0, %0 : i4
  %15 = add %0, %1 : i4
  %16 = sub %0, %1 : i4
  %17 = sub %0, %0 : i4
  %18 = mul %0, %3 : i4
  %19 = mul %0, %1 : i4
  %20 = not %4 : i4
  %21 = neg %0 : i4
  %22 = neg %21 : i4
  output "o0" %5
  output "o1" %6
  output "o2" %7
  output "o3" %8
  output "o4" %9
  output "o5" %10
  output "o6" %11
  output "o7" %12
  output "o8" %13
  output "o9" %14
  output "o10" %15
  output "o11" %16
  output "o12" %17
  output "o13" %18
  output "o14" %19
  output "o15" %20
  output "o16" %22
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = const 0x0 : i4
# CHECK-NEXT:   %2 = const 0xf : i4
# CHECK-NEXT:   output "o0" %1
# CHECK-NEXT:   output "o1" %0
# CHECK-NEXT:   output "o2" %0
# CHECK-NEXT:   output "o3" %1
# CHECK-NEXT:   output "o4" %2
# CHECK-NEXT:   output "o5" %0
# CHECK-NEXT:   output "o6" %0
# CHECK-NEXT:   output "o7" %2
# CHECK-NEXT:   output "o8" %0
# CHECK-NEXT:   output "o9" %1
# CHECK-NEXT:   output "o10" %0
# CHECK-NEXT:   output "o11" %0
# CHECK-NEXT:   output "o12" %1
# CHECK-NEXT:   output "o13" %0
# CHECK-NEXT:   output "o14" %1
# CHECK-NEXT:   output "o15" %0
# CHECK-NEXT:   output "o16" %0
# CHECK-NEXT: }
