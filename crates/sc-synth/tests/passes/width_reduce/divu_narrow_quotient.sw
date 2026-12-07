# RUN: word(width_reduce)
# MUTATE: width_reduce.div_dividend
# MUTATE: width_reduce.div_big
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = const 0x3 : i4
  %3 = and %0, %2 : i4
  %4 = divu %3, %1 : i4
  output "y" %4
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   output "y" %11
# CHECK-NEXT:   %2 = const 0x3 : i4
# CHECK-NEXT:   %3 = and %0, %2 : i4
# CHECK-NEXT:   %4 = extract %3, 0 : i2
# CHECK-NEXT:   %5 = extract %1, 0 : i2
# CHECK-NEXT:   %6 = divu %4, %5 : i2
# CHECK-NEXT:   %7 = zext %6 : i4
# CHECK-NEXT:   %8 = extract %1, 2 : i2
# CHECK-NEXT:   %9 = or_r %8 : i1
# CHECK-NEXT:   %10 = const 0x0 : i4
# CHECK-NEXT:   %11 = mux %9, %10, %7 : i4
# CHECK-NEXT: }
