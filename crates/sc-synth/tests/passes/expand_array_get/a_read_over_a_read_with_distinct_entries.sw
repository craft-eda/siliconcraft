# RUN: word(expand_array_get)
sc.word 1
module "top" {
  %0 = input "e0" : i2
  %1 = input "e1" : i2
  %2 = input "e2" : i2
  %3 = array_create %0, %1, %2 : !array<3 x i2>
  %4 = input "i" : i2
  %5 = array_get %3, %4 : i2 anchor 0
  %6 = array_create %5, %0 : !array<2 x i2>
  %7 = input "j" : i1
  %8 = array_get %6, %7 : i2 anchor 1
  output "o" %8
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "e0" : i2
# CHECK-NEXT:   %1 = input "e1" : i2
# CHECK-NEXT:   %2 = input "e2" : i2
# CHECK-NEXT:   %3 = input "i" : i2
# CHECK-NEXT:   %4 = input "j" : i1
# CHECK-NEXT:   output "o" %11
# CHECK-NEXT:   %5 = extract %3, 1 : i1
# CHECK-NEXT:   %6 = extract %3, 0 : i1
# CHECK-NEXT:   %7 = undef : i2 anchor 0 pad 0
# CHECK-NEXT:   %8 = mux %6, %7, %2 : i2
# CHECK-NEXT:   %9 = mux %6, %1, %0 : i2
# CHECK-NEXT:   %10 = mux %5, %8, %9 : i2
# CHECK-NEXT:   %11 = mux %4, %0, %10 : i2
# CHECK-NEXT: }
