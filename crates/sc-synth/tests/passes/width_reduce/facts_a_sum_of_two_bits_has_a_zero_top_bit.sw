# RUN: word(width_reduce)
sc.word 1
module "top" {
  %0 = input "a" : i3
  %1 = input "b" : i3
  %2 = const 0x1 : i3
  %3 = and %0, %2 : i3
  %4 = and %1, %2 : i3
  %5 = add %3, %4 : i3
  %6 = const 0x4 : i3
  %7 = and %5, %6 : i3
  output "o0" %7
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i3
# CHECK-NEXT:   %1 = input "b" : i3
# CHECK-NEXT:   output "o0" %2
# CHECK-NEXT:   %2 = const 0x0 : i3
# CHECK-NEXT: }
