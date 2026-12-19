# RUN: word(refine_undef)
sc.word 1
module "top" {
  %0 = input "a" : i2
  %1 = input "b" : i2
  %2 = undef : i1 anchor 0
  %3 = mux %2, %0, %1 : i2
  %4 = undef : i2 anchor 1
  %5 = mux %2, %4, %4 : i2
  output "o" %3
  output "p" %5
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i2
# CHECK-NEXT:   %1 = input "b" : i2
# CHECK-NEXT:   output "o" %3
# CHECK-NEXT:   output "p" %5
# CHECK-NEXT:   %2 = const 0x0 : i1
# CHECK-NEXT:   %3 = mux %2, %0, %1 : i2
# CHECK-NEXT:   %4 = const 0x0 : i2
# CHECK-NEXT:   %5 = mux %2, %4, %4 : i2
# CHECK-NEXT: }
# CHECK-NEXT: // undef: top anchor 0 = const 0x0 : i1
# CHECK-NEXT: // undef: top anchor 1 = const 0x0 : i2
