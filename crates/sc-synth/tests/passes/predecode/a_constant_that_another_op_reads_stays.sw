# RUN: word(predecode)
sc.word 1
module "top" {
  %0 = input "x" : i8
  %1 = const 0x12 : i8
  %2 = icmp eq %0, %1 : i1
  %3 = const 0x13 : i8
  %4 = icmp eq %0, %3 : i1
  %5 = const 0x22 : i8
  %6 = icmp eq %0, %5 : i1
  %7 = add %0, %1 : i8
  output "a" %2
  output "b" %4
  output "c" %6
  output "s" %7
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "x" : i8
# CHECK-NEXT:   output "a" %12
# CHECK-NEXT:   output "b" %15
# CHECK-NEXT:   output "c" %18
# CHECK-NEXT:   output "s" %2
# CHECK-NEXT:   %1 = const 0x12 : i8
# CHECK-NEXT:   %2 = add %0, %1 : i8
# CHECK-NEXT:   %3 = extract %0, 0 : i1
# CHECK-NEXT:   %4 = const 0x0 : i1
# CHECK-NEXT:   %5 = icmp eq %3, %4 : i1
# CHECK-NEXT:   %6 = extract %0, 1 : i3
# CHECK-NEXT:   %7 = const 0x1 : i3
# CHECK-NEXT:   %8 = icmp eq %6, %7 : i1
# CHECK-NEXT:   %9 = extract %0, 4 : i4
# CHECK-NEXT:   %10 = const 0x1 : i4
# CHECK-NEXT:   %11 = icmp eq %9, %10 : i1
# CHECK-NEXT:   %12 = and %5, %8, %11 : i1
# CHECK-NEXT:   %13 = const 0x1 : i1
# CHECK-NEXT:   %14 = icmp eq %3, %13 : i1
# CHECK-NEXT:   %15 = and %14, %8, %11 : i1
# CHECK-NEXT:   %16 = const 0x2 : i4
# CHECK-NEXT:   %17 = icmp eq %9, %16 : i1
# CHECK-NEXT:   %18 = and %5, %8, %17 : i1
# CHECK-NEXT: }
