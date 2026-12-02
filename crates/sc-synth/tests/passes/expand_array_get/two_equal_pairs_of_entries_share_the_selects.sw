# RUN: word(expand_array_get, canonicalize{undef=false})
sc.word 1
module "top" {
  %0 = input "e0" : i2
  %1 = input "e1" : i2
  %2 = array_create %0, %1, %0, %1 : !array<4 x i2>
  %3 = input "i" : i2
  %4 = array_get %2, %3 : i2 anchor 0
  output "o" %4
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "e0" : i2
# CHECK-NEXT:   %1 = input "e1" : i2
# CHECK-NEXT:   %2 = input "i" : i2
# CHECK-NEXT:   output "o" %4
# CHECK-NEXT:   %3 = extract %2, 0 : i1
# CHECK-NEXT:   %4 = mux %3, %1, %0 : i2
# CHECK-NEXT: }
