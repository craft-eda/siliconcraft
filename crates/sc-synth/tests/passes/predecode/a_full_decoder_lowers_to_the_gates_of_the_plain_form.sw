# RUN: word(predecode, lower)
sc.word 1
module "top" {
  %0 = input "x" : i4
  %1 = const 0x0 : i4
  %2 = icmp eq %0, %1 : i1
  %3 = const 0x1 : i4
  %4 = icmp eq %0, %3 : i1
  %5 = const 0x2 : i4
  %6 = icmp eq %0, %5 : i1
  %7 = const 0x3 : i4
  %8 = icmp eq %0, %7 : i1
  %9 = const 0x4 : i4
  %10 = icmp eq %0, %9 : i1
  %11 = const 0x5 : i4
  %12 = icmp eq %0, %11 : i1
  %13 = const 0x6 : i4
  %14 = icmp eq %0, %13 : i1
  %15 = const 0x7 : i4
  %16 = icmp eq %0, %15 : i1
  %17 = const 0x8 : i4
  %18 = icmp eq %0, %17 : i1
  %19 = const 0x9 : i4
  %20 = icmp eq %0, %19 : i1
  %21 = const 0xa : i4
  %22 = icmp eq %0, %21 : i1
  %23 = const 0xb : i4
  %24 = icmp eq %0, %23 : i1
  %25 = const 0xc : i4
  %26 = icmp eq %0, %25 : i1
  %27 = const 0xd : i4
  %28 = icmp eq %0, %27 : i1
  %29 = const 0xe : i4
  %30 = icmp eq %0, %29 : i1
  %31 = const 0xf : i4
  %32 = icmp eq %0, %31 : i1
  output "o0" %2
  output "o1" %4
  output "o2" %6
  output "o3" %8
  output "o4" %10
  output "o5" %12
  output "o6" %14
  output "o7" %16
  output "o8" %18
  output "o9" %20
  output "o10" %22
  output "o11" %24
  output "o12" %26
  output "o13" %28
  output "o14" %30
  output "o15" %32
}
# CHECK: sc.bit 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %1 = input "x" 0
# CHECK-NEXT:   %2 = input "x" 1
# CHECK-NEXT:   %3 = input "x" 2
# CHECK-NEXT:   %4 = input "x" 3
# CHECK-NEXT:   %5 = and ~%1, ~%2
# CHECK-NEXT:   %6 = and ~%3, ~%4
# CHECK-NEXT:   %7 = and %5, %6
# CHECK-NEXT:   %8 = and %1, ~%2
# CHECK-NEXT:   %9 = and %6, %8
# CHECK-NEXT:   %10 = and ~%1, %2
# CHECK-NEXT:   %11 = and %6, %10
# CHECK-NEXT:   %12 = and %1, %2
# CHECK-NEXT:   %13 = and %6, %12
# CHECK-NEXT:   %14 = and %3, ~%4
# CHECK-NEXT:   %15 = and %5, %14
# CHECK-NEXT:   %16 = and %8, %14
# CHECK-NEXT:   %17 = and %10, %14
# CHECK-NEXT:   %18 = and %12, %14
# CHECK-NEXT:   %19 = and ~%3, %4
# CHECK-NEXT:   %20 = and %5, %19
# CHECK-NEXT:   %21 = and %8, %19
# CHECK-NEXT:   %22 = and %10, %19
# CHECK-NEXT:   %23 = and %12, %19
# CHECK-NEXT:   %24 = and %3, %4
# CHECK-NEXT:   %25 = and %5, %24
# CHECK-NEXT:   %26 = and %8, %24
# CHECK-NEXT:   %27 = and %10, %24
# CHECK-NEXT:   %28 = and %12, %24
# CHECK-NEXT:   output "o0" 0 %7
# CHECK-NEXT:   output "o1" 0 %9
# CHECK-NEXT:   output "o2" 0 %11
# CHECK-NEXT:   output "o3" 0 %13
# CHECK-NEXT:   output "o4" 0 %15
# CHECK-NEXT:   output "o5" 0 %16
# CHECK-NEXT:   output "o6" 0 %17
# CHECK-NEXT:   output "o7" 0 %18
# CHECK-NEXT:   output "o8" 0 %20
# CHECK-NEXT:   output "o9" 0 %21
# CHECK-NEXT:   output "o10" 0 %22
# CHECK-NEXT:   output "o11" 0 %23
# CHECK-NEXT:   output "o12" 0 %25
# CHECK-NEXT:   output "o13" 0 %26
# CHECK-NEXT:   output "o14" 0 %27
# CHECK-NEXT:   output "o15" 0 %28
# CHECK-NEXT: }
