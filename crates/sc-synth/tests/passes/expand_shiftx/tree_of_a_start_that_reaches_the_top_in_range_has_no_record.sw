# RUN: word(expand_shiftx)
sc.word 1
module "top" {
  %0 = input "a" : i8
  %1 = input "s" : i2
  %2 = shiftx %0, %1 : i2 anchor 0
  output "o" %2
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i8
# CHECK-NEXT:   %1 = input "s" : i2
# CHECK-NEXT:   output "o" %10
# CHECK-NEXT:   %2 = extract %1, 1 : i1
# CHECK-NEXT:   %3 = extract %1, 0 : i1
# CHECK-NEXT:   %4 = extract %0, 3 : i2
# CHECK-NEXT:   %5 = extract %0, 2 : i2
# CHECK-NEXT:   %6 = mux %3, %4, %5 : i2
# CHECK-NEXT:   %7 = extract %0, 1 : i2
# CHECK-NEXT:   %8 = extract %0, 0 : i2
# CHECK-NEXT:   %9 = mux %3, %7, %8 : i2
# CHECK-NEXT:   %10 = mux %2, %6, %9 : i2
# CHECK-NEXT: }
