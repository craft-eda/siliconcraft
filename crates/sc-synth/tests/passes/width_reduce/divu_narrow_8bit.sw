# RUN: word(width_reduce)
# MUTATE: width_reduce.div_dividend
sc.word 1
module "top" {
  %0 = input "a" : i8
  %1 = input "b" : i8
  %2 = const 0xf : i8
  %3 = and %0, %2 : i8
  %4 = divu %3, %1 : i8
  output "y" %4
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i8
# CHECK-NEXT:   %1 = input "b" : i8
# CHECK-NEXT:   output "y" %11
# CHECK-NEXT:   %2 = const 0xf : i8
# CHECK-NEXT:   %3 = and %0, %2 : i8
# CHECK-NEXT:   %4 = extract %3, 0 : i4
# CHECK-NEXT:   %5 = extract %1, 0 : i4
# CHECK-NEXT:   %6 = divu %4, %5 : i4
# CHECK-NEXT:   %7 = zext %6 : i8
# CHECK-NEXT:   %8 = extract %1, 4 : i4
# CHECK-NEXT:   %9 = or_r %8 : i1
# CHECK-NEXT:   %10 = const 0x0 : i8
# CHECK-NEXT:   %11 = mux %9, %10, %7 : i8
# CHECK-NEXT: }
