# RUN: word(canonicalize)
# MUTATE: fold.shift_off
sc.word 1
module "top" {
  %0 = input "a" : i3
  %1 = const 0x1 : i3
  %2 = const 0x2 : i3
  %3 = const 0x3 : i3
  %4 = shru %0, %1 : i3
  %5 = shrs %0, %1 : i3
  %6 = shru %0, %2 : i3
  %7 = shrs %0, %3 : i3
  output "o0" %4
  output "o1" %5
  output "o2" %6
  output "o3" %7
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i3
# CHECK-NEXT:   output "o0" %3
# CHECK-NEXT:   output "o1" %4
# CHECK-NEXT:   output "o2" %7
# CHECK-NEXT:   output "o3" %8
# CHECK-NEXT:   %1 = extract %0, 1 : i2
# CHECK-NEXT:   %2 = const 0x0 : i1
# CHECK-NEXT:   %3 = concat %2, %1 : i3
# CHECK-NEXT:   %4 = sext %1 : i3
# CHECK-NEXT:   %5 = extract %0, 2 : i1
# CHECK-NEXT:   %6 = const 0x0 : i2
# CHECK-NEXT:   %7 = concat %6, %5 : i3
# CHECK-NEXT:   %8 = replicate %5, 3 : i3
# CHECK-NEXT: }
