# RUN: word(refine_undef)
# MUTATE: refine_undef.zero_is_one
# MUTATE: refine_undef.drop_record
sc.word 1
module "top" {
  %0 = input "a" : i3
  %1 = undef : i3 anchor 0
  %2 = add %0, %1 : i3
  output "o" %2
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i3
# CHECK-NEXT:   output "o" %2
# CHECK-NEXT:   %1 = const 0x0 : i3
# CHECK-NEXT:   %2 = add %0, %1 : i3
# CHECK-NEXT: }
# CHECK-NEXT: // undef: top anchor 0 = const 0x0 : i3
