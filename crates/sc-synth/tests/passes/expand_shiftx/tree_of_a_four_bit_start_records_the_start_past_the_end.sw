# RUN: word(expand_shiftx)
# MUTATE: expand_shiftx.drop_record
sc.word 1
module "top" {
  %0 = input "a" : i8
  %1 = input "s" : i4
  %2 = shiftx %0, %1 : i1 anchor 0
  output "o" %2
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i8
# CHECK-NEXT:   %1 = input "s" : i4
# CHECK-NEXT:   output "o" %22
# CHECK-NEXT:   %2 = extract %1, 3 : i1
# CHECK-NEXT:   %3 = const 0x0 : i1
# CHECK-NEXT:   %4 = extract %1, 2 : i1
# CHECK-NEXT:   %5 = extract %1, 1 : i1
# CHECK-NEXT:   %6 = extract %1, 0 : i1
# CHECK-NEXT:   %7 = extract %0, 7 : i1
# CHECK-NEXT:   %8 = extract %0, 6 : i1
# CHECK-NEXT:   %9 = mux %6, %7, %8 : i1
# CHECK-NEXT:   %10 = extract %0, 5 : i1
# CHECK-NEXT:   %11 = extract %0, 4 : i1
# CHECK-NEXT:   %12 = mux %6, %10, %11 : i1
# CHECK-NEXT:   %13 = mux %5, %9, %12 : i1
# CHECK-NEXT:   %14 = extract %0, 3 : i1
# CHECK-NEXT:   %15 = extract %0, 2 : i1
# CHECK-NEXT:   %16 = mux %6, %14, %15 : i1
# CHECK-NEXT:   %17 = extract %0, 1 : i1
# CHECK-NEXT:   %18 = extract %0, 0 : i1
# CHECK-NEXT:   %19 = mux %6, %17, %18 : i1
# CHECK-NEXT:   %20 = mux %5, %16, %19 : i1
# CHECK-NEXT:   %21 = mux %4, %13, %20 : i1
# CHECK-NEXT:   %22 = mux %2, %3, %21 : i1
# CHECK-NEXT: }
# CHECK-NEXT: // undef: top anchor 0 high = const 0x0 : i1
