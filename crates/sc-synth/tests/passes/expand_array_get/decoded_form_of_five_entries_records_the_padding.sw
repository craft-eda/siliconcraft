# RUN: word(expand_array_get)
# MUTATE: expand_array_get.drop_record
sc.word 1
module "top" {
  %0 = input "e0" : i4
  %1 = input "e1" : i4
  %2 = input "e2" : i4
  %3 = input "e3" : i4
  %4 = input "e4" : i4
  %5 = array_create %0, %1, %2, %3, %4 : !array<5 x i4>
  %6 = input "i" : i3
  %7 = array_get %5, %6 : i4 anchor 0
  output "o" %7
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "e0" : i4
# CHECK-NEXT:   %1 = input "e1" : i4
# CHECK-NEXT:   %2 = input "e2" : i4
# CHECK-NEXT:   %3 = input "e3" : i4
# CHECK-NEXT:   %4 = input "e4" : i4
# CHECK-NEXT:   %5 = input "i" : i3
# CHECK-NEXT:   output "o" %26
# CHECK-NEXT:   %6 = const 0x0 : i3
# CHECK-NEXT:   %7 = icmp eq %5, %6 : i1
# CHECK-NEXT:   %8 = sext %7 : i4
# CHECK-NEXT:   %9 = and %8, %0 : i4
# CHECK-NEXT:   %10 = const 0x1 : i3
# CHECK-NEXT:   %11 = icmp eq %5, %10 : i1
# CHECK-NEXT:   %12 = sext %11 : i4
# CHECK-NEXT:   %13 = and %12, %1 : i4
# CHECK-NEXT:   %14 = const 0x2 : i3
# CHECK-NEXT:   %15 = icmp eq %5, %14 : i1
# CHECK-NEXT:   %16 = sext %15 : i4
# CHECK-NEXT:   %17 = and %16, %2 : i4
# CHECK-NEXT:   %18 = const 0x3 : i3
# CHECK-NEXT:   %19 = icmp eq %5, %18 : i1
# CHECK-NEXT:   %20 = sext %19 : i4
# CHECK-NEXT:   %21 = and %20, %3 : i4
# CHECK-NEXT:   %22 = const 0x4 : i3
# CHECK-NEXT:   %23 = icmp eq %5, %22 : i1
# CHECK-NEXT:   %24 = sext %23 : i4
# CHECK-NEXT:   %25 = and %24, %4 : i4
# CHECK-NEXT:   %26 = or %9, %13, %17, %21, %25 : i4
# CHECK-NEXT: }
# CHECK-NEXT: // undef: top anchor 0 pad 0 = const 0x0 : i4
# CHECK-NEXT: // undef: top anchor 0 pad 1 = const 0x0 : i4
