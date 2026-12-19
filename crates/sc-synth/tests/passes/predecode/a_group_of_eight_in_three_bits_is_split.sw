# RUN: word(predecode)
# MUTATE: predecode.polarity
# MUTATE: predecode.shared_term
# MUTATE: predecode.no_share_fields
sc.word 1
module "top" {
  %0 = input "x" : i3
  %1 = const 0x0 : i3
  %2 = icmp eq %0, %1 : i1
  %3 = const 0x1 : i3
  %4 = icmp eq %0, %3 : i1
  %5 = const 0x2 : i3
  %6 = icmp eq %0, %5 : i1
  %7 = const 0x3 : i3
  %8 = icmp eq %0, %7 : i1
  %9 = const 0x4 : i3
  %10 = icmp eq %0, %9 : i1
  %11 = const 0x5 : i3
  %12 = icmp eq %0, %11 : i1
  %13 = const 0x6 : i3
  %14 = icmp eq %0, %13 : i1
  %15 = const 0x7 : i3
  %16 = icmp eq %0, %15 : i1
  output "o0" %2
  output "o1" %4
  output "o2" %6
  output "o3" %8
  output "o4" %10
  output "o5" %12
  output "o6" %14
  output "o7" %16
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "x" : i3
# CHECK-NEXT:   output "o0" %7
# CHECK-NEXT:   output "o1" %10
# CHECK-NEXT:   output "o2" %13
# CHECK-NEXT:   output "o3" %14
# CHECK-NEXT:   output "o4" %17
# CHECK-NEXT:   output "o5" %18
# CHECK-NEXT:   output "o6" %21
# CHECK-NEXT:   output "o7" %22
# CHECK-NEXT:   %1 = extract %0, 0 : i1
# CHECK-NEXT:   %2 = const 0x0 : i1
# CHECK-NEXT:   %3 = icmp eq %1, %2 : i1
# CHECK-NEXT:   %4 = extract %0, 1 : i2
# CHECK-NEXT:   %5 = const 0x0 : i2
# CHECK-NEXT:   %6 = icmp eq %4, %5 : i1
# CHECK-NEXT:   %7 = and %3, %6 : i1
# CHECK-NEXT:   %8 = const 0x1 : i1
# CHECK-NEXT:   %9 = icmp eq %1, %8 : i1
# CHECK-NEXT:   %10 = and %9, %6 : i1
# CHECK-NEXT:   %11 = const 0x1 : i2
# CHECK-NEXT:   %12 = icmp eq %4, %11 : i1
# CHECK-NEXT:   %13 = and %3, %12 : i1
# CHECK-NEXT:   %14 = and %9, %12 : i1
# CHECK-NEXT:   %15 = const 0x2 : i2
# CHECK-NEXT:   %16 = icmp eq %4, %15 : i1
# CHECK-NEXT:   %17 = and %3, %16 : i1
# CHECK-NEXT:   %18 = and %9, %16 : i1
# CHECK-NEXT:   %19 = const 0x3 : i2
# CHECK-NEXT:   %20 = icmp eq %4, %19 : i1
# CHECK-NEXT:   %21 = and %3, %20 : i1
# CHECK-NEXT:   %22 = and %9, %20 : i1
# CHECK-NEXT: }
