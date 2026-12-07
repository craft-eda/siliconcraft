# RUN: word(width_reduce)
# MUTATE: width_reduce.div_dividend
# MUTATE: width_reduce.div_big
sc.word 1
module "top" {
  %0 = input "b" : i16
  %1 = const 0x5 : i16
  %2 = divu %1, %0 : i16
  output "y" %2
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "b" : i16
# CHECK-NEXT:   output "y" %8
# CHECK-NEXT:   %1 = const 0x5 : i3
# CHECK-NEXT:   %2 = extract %0, 0 : i3
# CHECK-NEXT:   %3 = divu %1, %2 : i3
# CHECK-NEXT:   %4 = zext %3 : i16
# CHECK-NEXT:   %5 = extract %0, 3 : i13
# CHECK-NEXT:   %6 = or_r %5 : i1
# CHECK-NEXT:   %7 = const 0x0 : i16
# CHECK-NEXT:   %8 = mux %6, %7, %4 : i16
# CHECK-NEXT: }
