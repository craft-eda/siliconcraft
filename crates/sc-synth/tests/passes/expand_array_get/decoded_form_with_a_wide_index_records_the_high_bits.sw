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
  %6 = input "i" : i6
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
# CHECK-NEXT:   %5 = input "i" : i6
# CHECK-NEXT:   output "o" %27
# CHECK-NEXT:   %6 = extract %5, 0 : i3
# CHECK-NEXT:   %7 = const 0x0 : i3
# CHECK-NEXT:   %8 = icmp eq %6, %7 : i1
# CHECK-NEXT:   %9 = sext %8 : i4
# CHECK-NEXT:   %10 = and %9, %0 : i4
# CHECK-NEXT:   %11 = const 0x1 : i3
# CHECK-NEXT:   %12 = icmp eq %6, %11 : i1
# CHECK-NEXT:   %13 = sext %12 : i4
# CHECK-NEXT:   %14 = and %13, %1 : i4
# CHECK-NEXT:   %15 = const 0x2 : i3
# CHECK-NEXT:   %16 = icmp eq %6, %15 : i1
# CHECK-NEXT:   %17 = sext %16 : i4
# CHECK-NEXT:   %18 = and %17, %2 : i4
# CHECK-NEXT:   %19 = const 0x3 : i3
# CHECK-NEXT:   %20 = icmp eq %6, %19 : i1
# CHECK-NEXT:   %21 = sext %20 : i4
# CHECK-NEXT:   %22 = and %21, %3 : i4
# CHECK-NEXT:   %23 = const 0x4 : i3
# CHECK-NEXT:   %24 = icmp eq %6, %23 : i1
# CHECK-NEXT:   %25 = sext %24 : i4
# CHECK-NEXT:   %26 = and %25, %4 : i4
# CHECK-NEXT:   %27 = or %10, %14, %18, %22, %26 : i4
# CHECK-NEXT: }
# CHECK-NEXT: // undef: top anchor 0 high = other_arm
# CHECK-NEXT: // undef: top anchor 0 pad 0 = const 0x0 : i4
# CHECK-NEXT: // undef: top anchor 0 pad 1 = const 0x0 : i4
