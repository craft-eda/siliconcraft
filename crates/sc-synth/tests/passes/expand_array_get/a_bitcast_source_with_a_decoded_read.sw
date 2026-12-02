# RUN: word(expand_array_get)
sc.word 1
module "top" {
  %0 = input "x" : i32
  %1 = bitcast %0 : !array<8 x i4>
  %2 = input "i" : i3
  %3 = array_get %1, %2 : i4 anchor 0
  output "o" %3
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "x" : i32
# CHECK-NEXT:   %1 = input "i" : i3
# CHECK-NEXT:   output "o" %42
# CHECK-NEXT:   %2 = const 0x0 : i3
# CHECK-NEXT:   %3 = icmp eq %1, %2 : i1
# CHECK-NEXT:   %4 = sext %3 : i4
# CHECK-NEXT:   %5 = extract %0, 0 : i4
# CHECK-NEXT:   %6 = and %4, %5 : i4
# CHECK-NEXT:   %7 = const 0x1 : i3
# CHECK-NEXT:   %8 = icmp eq %1, %7 : i1
# CHECK-NEXT:   %9 = sext %8 : i4
# CHECK-NEXT:   %10 = extract %0, 4 : i4
# CHECK-NEXT:   %11 = and %9, %10 : i4
# CHECK-NEXT:   %12 = const 0x2 : i3
# CHECK-NEXT:   %13 = icmp eq %1, %12 : i1
# CHECK-NEXT:   %14 = sext %13 : i4
# CHECK-NEXT:   %15 = extract %0, 8 : i4
# CHECK-NEXT:   %16 = and %14, %15 : i4
# CHECK-NEXT:   %17 = const 0x3 : i3
# CHECK-NEXT:   %18 = icmp eq %1, %17 : i1
# CHECK-NEXT:   %19 = sext %18 : i4
# CHECK-NEXT:   %20 = extract %0, 12 : i4
# CHECK-NEXT:   %21 = and %19, %20 : i4
# CHECK-NEXT:   %22 = const 0x4 : i3
# CHECK-NEXT:   %23 = icmp eq %1, %22 : i1
# CHECK-NEXT:   %24 = sext %23 : i4
# CHECK-NEXT:   %25 = extract %0, 16 : i4
# CHECK-NEXT:   %26 = and %24, %25 : i4
# CHECK-NEXT:   %27 = const 0x5 : i3
# CHECK-NEXT:   %28 = icmp eq %1, %27 : i1
# CHECK-NEXT:   %29 = sext %28 : i4
# CHECK-NEXT:   %30 = extract %0, 20 : i4
# CHECK-NEXT:   %31 = and %29, %30 : i4
# CHECK-NEXT:   %32 = const 0x6 : i3
# CHECK-NEXT:   %33 = icmp eq %1, %32 : i1
# CHECK-NEXT:   %34 = sext %33 : i4
# CHECK-NEXT:   %35 = extract %0, 24 : i4
# CHECK-NEXT:   %36 = and %34, %35 : i4
# CHECK-NEXT:   %37 = const 0x7 : i3
# CHECK-NEXT:   %38 = icmp eq %1, %37 : i1
# CHECK-NEXT:   %39 = sext %38 : i4
# CHECK-NEXT:   %40 = extract %0, 28 : i4
# CHECK-NEXT:   %41 = and %39, %40 : i4
# CHECK-NEXT:   %42 = or %6, %11, %16, %21, %26, %31, %36, %41 : i4
# CHECK-NEXT: }
