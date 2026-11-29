# RUN: word(width_reduce)
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = const 0x7 : i4
  %3 = and %0, %2 : i4
  %4 = divs %3, %1 : i4
  %5 = mods %3, %1 : i4
  output "o0" %4
  output "o1" %5
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   %2 = const 0x7 : i4
# CHECK-NEXT:   %3 = and %0, %2 : i4
# CHECK-NEXT:   %4 = divs %3, %1 : i4
# CHECK-NEXT:   %5 = mods %3, %1 : i4
# CHECK-NEXT:   output "o0" %4
# CHECK-NEXT:   output "o1" %5
# CHECK-NEXT: }
