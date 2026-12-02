# RUN: word(expand_array_get, canonicalize{undef=false})
sc.word 1
module "top" {
  %0 = input "e0" : i4
  %1 = array_create %0, %0, %0, %0, %0, %0, %0, %0 : !array<8 x i4>
  %2 = input "i" : i3
  %3 = array_get %1, %2 : i4 anchor 0
  output "o" %3
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "e0" : i4
# CHECK-NEXT:   %1 = input "i" : i3
# CHECK-NEXT:   output "o" %34
# CHECK-NEXT:   %2 = const 0x0 : i3
# CHECK-NEXT:   %3 = icmp eq %1, %2 : i1
# CHECK-NEXT:   %4 = sext %3 : i4
# CHECK-NEXT:   %5 = and %4, %0 : i4
# CHECK-NEXT:   %6 = const 0x1 : i3
# CHECK-NEXT:   %7 = icmp eq %1, %6 : i1
# CHECK-NEXT:   %8 = sext %7 : i4
# CHECK-NEXT:   %9 = and %8, %0 : i4
# CHECK-NEXT:   %10 = const 0x2 : i3
# CHECK-NEXT:   %11 = icmp eq %1, %10 : i1
# CHECK-NEXT:   %12 = sext %11 : i4
# CHECK-NEXT:   %13 = and %12, %0 : i4
# CHECK-NEXT:   %14 = const 0x3 : i3
# CHECK-NEXT:   %15 = icmp eq %1, %14 : i1
# CHECK-NEXT:   %16 = sext %15 : i4
# CHECK-NEXT:   %17 = and %16, %0 : i4
# CHECK-NEXT:   %18 = const 0x4 : i3
# CHECK-NEXT:   %19 = icmp eq %1, %18 : i1
# CHECK-NEXT:   %20 = sext %19 : i4
# CHECK-NEXT:   %21 = and %20, %0 : i4
# CHECK-NEXT:   %22 = const 0x5 : i3
# CHECK-NEXT:   %23 = icmp eq %1, %22 : i1
# CHECK-NEXT:   %24 = sext %23 : i4
# CHECK-NEXT:   %25 = and %24, %0 : i4
# CHECK-NEXT:   %26 = const 0x6 : i3
# CHECK-NEXT:   %27 = icmp eq %1, %26 : i1
# CHECK-NEXT:   %28 = sext %27 : i4
# CHECK-NEXT:   %29 = and %28, %0 : i4
# CHECK-NEXT:   %30 = const 0x7 : i3
# CHECK-NEXT:   %31 = icmp eq %1, %30 : i1
# CHECK-NEXT:   %32 = sext %31 : i4
# CHECK-NEXT:   %33 = and %32, %0 : i4
# CHECK-NEXT:   %34 = or %5, %9, %13, %17, %21, %25, %29, %33 : i4
# CHECK-NEXT: }
