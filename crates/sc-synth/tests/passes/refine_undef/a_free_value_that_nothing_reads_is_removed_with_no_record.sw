# RUN: word(refine_undef)
# MUTATE: refine_undef.keep_unread
sc.word 1
module "top" {
  %0 = input "a" : i2
  %1 = undef : i2 anchor 0
  output "o" %0
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i2
# CHECK-NEXT:   output "o" %0
# CHECK-NEXT: }
