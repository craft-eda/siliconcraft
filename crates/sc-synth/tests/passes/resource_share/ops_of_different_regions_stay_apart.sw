# RUN: word(resource_share)
# MUTATE: resource_share.key_ignores_tag
sc.word 1
dp_region #0 "p"
dp_region #1 "q"
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = input "c" : i4
  %3 = input "d" : i4
  %4 = input "s" : i1
  %5 = add %0, %1 : i4 #0
  %6 = add %2, %3 : i4 #1
  %7 = mux %4, %5, %6 : i4
  output "o" %7
}
# CHECK: sc.word 1
# CHECK-NEXT: dp_region #0 "p"
# CHECK-NEXT: dp_region #1 "q"
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   %2 = input "c" : i4
# CHECK-NEXT:   %3 = input "d" : i4
# CHECK-NEXT:   %4 = input "s" : i1
# CHECK-NEXT:   %5 = add %0, %1 : i4 #0
# CHECK-NEXT:   %6 = add %2, %3 : i4 #1
# CHECK-NEXT:   %7 = mux %4, %5, %6 : i4
# CHECK-NEXT:   output "o" %7
# CHECK-NEXT: }
