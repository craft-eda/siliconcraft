# RUN: word(expand_array_get)
sc.word 1
module "top" {
  %0 = input "x" : i8
  %1 = bitcast %0 : !array<4 x i2>
  %2 = input "i" : i2
  %3 = array_get %1, %2 : i2 anchor 0
  output "o" %3
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "x" : i8
# CHECK-NEXT:   %1 = input "i" : i2
# CHECK-NEXT:   output "o" %10
# CHECK-NEXT:   %2 = extract %1, 1 : i1
# CHECK-NEXT:   %3 = extract %1, 0 : i1
# CHECK-NEXT:   %4 = extract %0, 6 : i2
# CHECK-NEXT:   %5 = extract %0, 4 : i2
# CHECK-NEXT:   %6 = mux %3, %4, %5 : i2
# CHECK-NEXT:   %7 = extract %0, 2 : i2
# CHECK-NEXT:   %8 = extract %0, 0 : i2
# CHECK-NEXT:   %9 = mux %3, %7, %8 : i2
# CHECK-NEXT:   %10 = mux %2, %6, %9 : i2
# CHECK-NEXT: }
