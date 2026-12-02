# RUN: word(width_reduce)
sc.word 1
dp_region #0 "adder"
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = add %0, %1 : i4 #0
  %3 = extract %2, 0 : i3
  output "o0" %3
}
# CHECK: sc.word 1
# CHECK-NEXT: dp_region #0 "adder"
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   %2 = add %0, %1 : i4 #0
# CHECK-NEXT:   %3 = extract %2, 0 : i3
# CHECK-NEXT:   output "o0" %3
# CHECK-NEXT: }
