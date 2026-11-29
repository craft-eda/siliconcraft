# RUN: word(canonicalize)
sc.word 1
dp_region #0 "adder"
module "top" {
  %0 = input "a" : i4
  %1 = const 0x0 : i4
  %2 = add %0, %1 : i4 #0
  %3 = add %2, %1 : i4
  output "o0" %3
}
# CHECK: sc.word 1
# CHECK-NEXT: dp_region #0 "adder"
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = const 0x0 : i4
# CHECK-NEXT:   %2 = add %0, %1 : i4 #0
# CHECK-NEXT:   output "o0" %2
# CHECK-NEXT: }
