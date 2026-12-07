# RUN: word(width_reduce)
# MUTATE: width_reduce.div_dividend
# MUTATE: width_reduce.div_big
sc.word 1
module "top" {
  %0 = input "b" : i4
  %1 = input "s" : i1
  %2 = const 0x5 : i4
  %3 = const 0x0 : i4
  %4 = modu %2, %0 : i4
  %5 = mux %1, %4, %3 : i4
  output "y" %5
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "b" : i4
# CHECK-NEXT:   %1 = input "s" : i1
# CHECK-NEXT:   output "y" %11
# CHECK-NEXT:   %2 = const 0x0 : i4
# CHECK-NEXT:   %3 = extract %0, 3 : i1
# CHECK-NEXT:   %4 = or_r %3 : i1
# CHECK-NEXT:   %5 = const 0x5 : i4
# CHECK-NEXT:   %6 = const 0x5 : i3
# CHECK-NEXT:   %7 = extract %0, 0 : i3
# CHECK-NEXT:   %8 = modu %6, %7 : i3
# CHECK-NEXT:   %9 = zext %8 : i4
# CHECK-NEXT:   %10 = mux %4, %5, %9 : i4
# CHECK-NEXT:   %11 = mux %1, %10, %2 : i4
# CHECK-NEXT: }
