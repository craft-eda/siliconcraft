# RUN: word(refine_undef)
# MUTATE: refine_undef.keep_freeze
# MUTATE: refine_undef.freeze_is_zero
sc.word 1
module "top" {
  %0 = input "a" : i2
  %1 = undef : i2 anchor 0
  %2 = freeze %0 : i2
  %3 = freeze %1 : i2
  %4 = add %0, %2 : i2
  output "o" %4
  output "z" %3
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i2
# CHECK-NEXT:   output "o" %1
# CHECK-NEXT:   output "z" %2
# CHECK-NEXT:   %1 = add %0, %0 : i2
# CHECK-NEXT:   %2 = const 0x0 : i2
# CHECK-NEXT: }
# CHECK-NEXT: // undef: top anchor 0 = const 0x0 : i2
