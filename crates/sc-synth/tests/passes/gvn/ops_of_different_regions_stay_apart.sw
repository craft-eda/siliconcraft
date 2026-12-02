# RUN: word(gvn)
# MUTATE: gvn.drop_region
sc.word 1
dp_region #0 "p"
dp_region #1 "q"
module "top" {
  %0 = input "a" : i3
  %1 = input "b" : i3
  %2 = add %0, %1 : i3 #0
  %3 = add %0, %1 : i3 #1
  output "x" %2
  output "y" %3
}
# CHECK: sc.word 1
# CHECK-NEXT: dp_region #0 "p"
# CHECK-NEXT: dp_region #1 "q"
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i3
# CHECK-NEXT:   %1 = input "b" : i3
# CHECK-NEXT:   %2 = add %0, %1 : i3 #0
# CHECK-NEXT:   %3 = add %0, %1 : i3 #1
# CHECK-NEXT:   output "x" %2
# CHECK-NEXT:   output "y" %3
# CHECK-NEXT: }
