# RUN: word(gvn)
sc.word 1
dp_region #0 "p"
module "top" {
  %0 = input "a" : i3
  %1 = input "b" : i3
  %2 = add %0, %1 : i3 #0
  %3 = add %0, %1 : i3 #0
  output "x" %2
  output "y" %3
}
# CHECK: sc.word 1
# CHECK-NEXT: dp_region #0 "p"
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i3
# CHECK-NEXT:   %1 = input "b" : i3
# CHECK-NEXT:   %2 = add %0, %1 : i3 #0
# CHECK-NEXT:   output "x" %2
# CHECK-NEXT:   output "y" %2
# CHECK-NEXT: }
