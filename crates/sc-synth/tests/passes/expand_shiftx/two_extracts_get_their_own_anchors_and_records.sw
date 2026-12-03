# RUN: word(expand_shiftx)
sc.word 1
module "top" {
  %0 = input "a" : i8
  %1 = input "s" : i3
  %2 = input "t" : i4
  %3 = shiftx %0, %1 : i2 anchor 0
  %4 = shiftx %0, %2 : i1 anchor 1
  output "o" %3
  output "p" %4
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i8
# CHECK-NEXT:   %1 = input "s" : i3
# CHECK-NEXT:   %2 = input "t" : i4
# CHECK-NEXT:   output "o" %22
# CHECK-NEXT:   output "p" %41
# CHECK-NEXT:   %3 = extract %1, 2 : i1
# CHECK-NEXT:   %4 = extract %1, 1 : i1
# CHECK-NEXT:   %5 = extract %1, 0 : i1
# CHECK-NEXT:   %6 = const 0x0 : i1
# CHECK-NEXT:   %7 = extract %0, 7 : i1
# CHECK-NEXT:   %8 = concat %6, %7 : i2
# CHECK-NEXT:   %9 = extract %0, 6 : i2
# CHECK-NEXT:   %10 = mux %5, %8, %9 : i2
# CHECK-NEXT:   %11 = extract %0, 5 : i2
# CHECK-NEXT:   %12 = extract %0, 4 : i2
# CHECK-NEXT:   %13 = mux %5, %11, %12 : i2
# CHECK-NEXT:   %14 = mux %4, %10, %13 : i2
# CHECK-NEXT:   %15 = extract %0, 3 : i2
# CHECK-NEXT:   %16 = extract %0, 2 : i2
# CHECK-NEXT:   %17 = mux %5, %15, %16 : i2
# CHECK-NEXT:   %18 = extract %0, 1 : i2
# CHECK-NEXT:   %19 = extract %0, 0 : i2
# CHECK-NEXT:   %20 = mux %5, %18, %19 : i2
# CHECK-NEXT:   %21 = mux %4, %17, %20 : i2
# CHECK-NEXT:   %22 = mux %3, %14, %21 : i2
# CHECK-NEXT:   %23 = extract %2, 3 : i1
# CHECK-NEXT:   %24 = extract %2, 2 : i1
# CHECK-NEXT:   %25 = extract %2, 1 : i1
# CHECK-NEXT:   %26 = extract %2, 0 : i1
# CHECK-NEXT:   %27 = extract %0, 6 : i1
# CHECK-NEXT:   %28 = mux %26, %7, %27 : i1
# CHECK-NEXT:   %29 = extract %0, 5 : i1
# CHECK-NEXT:   %30 = extract %0, 4 : i1
# CHECK-NEXT:   %31 = mux %26, %29, %30 : i1
# CHECK-NEXT:   %32 = mux %25, %28, %31 : i1
# CHECK-NEXT:   %33 = extract %0, 3 : i1
# CHECK-NEXT:   %34 = extract %0, 2 : i1
# CHECK-NEXT:   %35 = mux %26, %33, %34 : i1
# CHECK-NEXT:   %36 = extract %0, 1 : i1
# CHECK-NEXT:   %37 = extract %0, 0 : i1
# CHECK-NEXT:   %38 = mux %26, %36, %37 : i1
# CHECK-NEXT:   %39 = mux %25, %35, %38 : i1
# CHECK-NEXT:   %40 = mux %24, %32, %39 : i1
# CHECK-NEXT:   %41 = mux %23, %6, %40 : i1
# CHECK-NEXT: }
# CHECK-NEXT: // undef: top anchor 0 pad 0 = const 0x0 : i2
# CHECK-NEXT: // undef: top anchor 1 high = const 0x0 : i1
