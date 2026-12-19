# RUN: word(predecode)
# MUTATE: predecode.polarity
# MUTATE: predecode.shared_term
# MUTATE: predecode.no_share_fields
# MUTATE: predecode.keep_old
sc.word 1
module "top" {
  %0 = input "x" : i8
  %1 = const 0x12 : i8
  %2 = icmp eq %0, %1 : i1
  %3 = const 0x13 : i8
  %4 = icmp eq %0, %3 : i1
  %5 = const 0x22 : i8
  %6 = icmp eq %0, %5 : i1
  output "o0" %2
  output "o1" %4
  output "o2" %6
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "x" : i8
# CHECK-NEXT:   output "o0" %10
# CHECK-NEXT:   output "o1" %13
# CHECK-NEXT:   output "o2" %16
# CHECK-NEXT:   %1 = extract %0, 0 : i1
# CHECK-NEXT:   %2 = const 0x0 : i1
# CHECK-NEXT:   %3 = icmp eq %1, %2 : i1
# CHECK-NEXT:   %4 = extract %0, 1 : i3
# CHECK-NEXT:   %5 = const 0x1 : i3
# CHECK-NEXT:   %6 = icmp eq %4, %5 : i1
# CHECK-NEXT:   %7 = extract %0, 4 : i4
# CHECK-NEXT:   %8 = const 0x1 : i4
# CHECK-NEXT:   %9 = icmp eq %7, %8 : i1
# CHECK-NEXT:   %10 = and %3, %6, %9 : i1
# CHECK-NEXT:   %11 = const 0x1 : i1
# CHECK-NEXT:   %12 = icmp eq %1, %11 : i1
# CHECK-NEXT:   %13 = and %12, %6, %9 : i1
# CHECK-NEXT:   %14 = const 0x2 : i4
# CHECK-NEXT:   %15 = icmp eq %7, %14 : i1
# CHECK-NEXT:   %16 = and %3, %6, %15 : i1
# CHECK-NEXT: }
