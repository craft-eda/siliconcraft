# RUN: word(canonicalize)
sc.word 1
module "top" {
  %0 = input "a" : i2
  %1 = const 0x2 : i2
  %2 = mods %0, %1 : i2
  output "y" %2
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i2
# CHECK-NEXT:   %1 = const 0x2 : i2
# CHECK-NEXT:   %2 = mods %0, %1 : i2
# CHECK-NEXT:   output "y" %2
# CHECK-NEXT: }
