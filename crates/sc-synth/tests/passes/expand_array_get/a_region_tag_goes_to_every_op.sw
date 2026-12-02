# RUN: word(expand_array_get)
# MUTATE: expand_array_get.drop_tag
sc.word 1
dp_region #0 "p"
module "top" {
  %0 = input "e0" : i2
  %1 = input "e1" : i2
  %2 = input "e2" : i2
  %3 = input "e3" : i2
  %4 = array_create %0, %1, %2, %3 : !array<4 x i2>
  %5 = input "i" : i2
  %6 = array_get %4, %5 : i2 #0 anchor 0
  output "o" %6
}
# CHECK: sc.word 1
# CHECK-NEXT: dp_region #0 "p"
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "e0" : i2
# CHECK-NEXT:   %1 = input "e1" : i2
# CHECK-NEXT:   %2 = input "e2" : i2
# CHECK-NEXT:   %3 = input "e3" : i2
# CHECK-NEXT:   %4 = input "i" : i2
# CHECK-NEXT:   output "o" %9
# CHECK-NEXT:   %5 = extract %4, 1 : i1 #0
# CHECK-NEXT:   %6 = extract %4, 0 : i1 #0
# CHECK-NEXT:   %7 = mux %6, %3, %2 : i2 #0
# CHECK-NEXT:   %8 = mux %6, %1, %0 : i2 #0
# CHECK-NEXT:   %9 = mux %5, %7, %8 : i2 #0
# CHECK-NEXT: }
