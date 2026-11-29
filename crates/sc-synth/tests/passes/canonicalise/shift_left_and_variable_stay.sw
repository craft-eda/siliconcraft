# RUN: word(canonicalise)
sc.word 1
module "top" {
  %0 = input "a" : i3
  %1 = input "s" : i3
  %2 = const 0x1 : i3
  %3 = shl %0, %2 : i3
  %4 = shru %0, %1 : i3
  %5 = shrs %0, %1 : i3
  output "o0" %3
  output "o1" %4
  output "o2" %5
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i3
# CHECK-NEXT:   %1 = input "s" : i3
# CHECK-NEXT:   %2 = const 0x1 : i3
# CHECK-NEXT:   %3 = shl %0, %2 : i3
# CHECK-NEXT:   %4 = shru %0, %1 : i3
# CHECK-NEXT:   %5 = shrs %0, %1 : i3
# CHECK-NEXT:   output "o0" %3
# CHECK-NEXT:   output "o1" %4
# CHECK-NEXT:   output "o2" %5
# CHECK-NEXT: }
