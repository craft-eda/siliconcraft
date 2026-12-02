# RUN: word(expand_array_get)
# MUTATE: expand_array_get.drop_record
sc.word 1
module "top" {
  %0 = input "e0" : i1
  %1 = input "e1" : i1
  %2 = input "e2" : i1
  %3 = input "e3" : i1
  %4 = input "e4" : i1
  %5 = array_create %0, %1, %2, %3, %4 : !array<5 x i1>
  %6 = input "i" : i5
  %7 = array_get %5, %6 : i1 anchor 0
  output "o" %7
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "e0" : i1
# CHECK-NEXT:   %1 = input "e1" : i1
# CHECK-NEXT:   %2 = input "e2" : i1
# CHECK-NEXT:   %3 = input "e3" : i1
# CHECK-NEXT:   %4 = input "e4" : i1
# CHECK-NEXT:   %5 = input "i" : i5
# CHECK-NEXT:   output "o" %16
# CHECK-NEXT:   %6 = extract %5, 2 : i1
# CHECK-NEXT:   %7 = extract %5, 1 : i1
# CHECK-NEXT:   %8 = undef : i1 anchor 0 pad 1
# CHECK-NEXT:   %9 = extract %5, 0 : i1
# CHECK-NEXT:   %10 = undef : i1 anchor 0 pad 0
# CHECK-NEXT:   %11 = mux %9, %10, %4 : i1
# CHECK-NEXT:   %12 = mux %7, %8, %11 : i1
# CHECK-NEXT:   %13 = mux %9, %3, %2 : i1
# CHECK-NEXT:   %14 = mux %9, %1, %0 : i1
# CHECK-NEXT:   %15 = mux %7, %13, %14 : i1
# CHECK-NEXT:   %16 = mux %6, %12, %15 : i1
# CHECK-NEXT: }
# CHECK-NEXT: // undef: top anchor 0 high = other_arm
