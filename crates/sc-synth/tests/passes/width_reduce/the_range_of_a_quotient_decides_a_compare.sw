# RUN: word(width_reduce)
# MUTATE: facts.div_range
sc.word 1
module "top" {
  %0 = input "b" : i2
  %1 = zext %0 : i4
  %2 = const 0x1 : i4
  %3 = or %1, %2 : i4
  %4 = input "a" : i2
  %5 = zext %4 : i4
  %6 = divu %5, %3 : i4
  %7 = const 0x1 : i4
  %8 = icmp ugt %6, %7 : i1
  output "o" %8
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "b" : i2
# CHECK-NEXT:   %1 = input "a" : i2
# CHECK-NEXT:   output "o" %14
# CHECK-NEXT:   %2 = zext %0 : i4
# CHECK-NEXT:   %3 = const 0x1 : i4
# CHECK-NEXT:   %4 = or %2, %3 : i4
# CHECK-NEXT:   %5 = extract %4, 0 : i2
# CHECK-NEXT:   %6 = divu %1, %5 : i2
# CHECK-NEXT:   %7 = zext %6 : i4
# CHECK-NEXT:   %8 = extract %4, 2 : i2
# CHECK-NEXT:   %9 = or_r %8 : i1
# CHECK-NEXT:   %10 = const 0x0 : i4
# CHECK-NEXT:   %11 = mux %9, %10, %7 : i4
# CHECK-NEXT:   %12 = extract %11, 0 : i2
# CHECK-NEXT:   %13 = const 0x1 : i2
# CHECK-NEXT:   %14 = icmp ult %13, %12 : i1
# CHECK-NEXT: }
