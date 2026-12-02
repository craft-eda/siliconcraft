# RUN: word(resource_share)
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = input "c" : i4
  %3 = input "d" : i4
  %4 = input "sel" : i2
  %5 = add %0, %1 : i4
  %6 = add %2, %3 : i4
  %7 = onehot_mux %4, %5, %6 : i4
  output "o" %7
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   %2 = input "c" : i4
# CHECK-NEXT:   %3 = input "d" : i4
# CHECK-NEXT:   %4 = input "sel" : i2
# CHECK-NEXT:   %5 = add %0, %1 : i4
# CHECK-NEXT:   %6 = add %2, %3 : i4
# CHECK-NEXT:   %7 = onehot_mux %4, %5, %6 : i4
# CHECK-NEXT:   output "o" %7
# CHECK-NEXT: }
