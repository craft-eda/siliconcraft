# RUN: word(canonicalize)
# MUTATE: fold.add_eq_plain_k
sc.word 1
module "top" {
  %0 = input "a" : i3
  %1 = input "b" : i3
  %2 = input "k" : i3
  %3 = add %0, %1 : i3
  %4 = icmp eq %3, %2 : i1
  output "o0" %4
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i3
# CHECK-NEXT:   %1 = input "b" : i3
# CHECK-NEXT:   %2 = input "k" : i3
# CHECK-NEXT:   output "o0" %12
# CHECK-NEXT:   %3 = and %0, %1 : i3
# CHECK-NEXT:   %4 = or %0, %1 : i3
# CHECK-NEXT:   %5 = not %2 : i3
# CHECK-NEXT:   %6 = and %4, %5 : i3
# CHECK-NEXT:   %7 = or %3, %6 : i3
# CHECK-NEXT:   %8 = extract %7, 0 : i2
# CHECK-NEXT:   %9 = const 0x0 : i1
# CHECK-NEXT:   %10 = concat %8, %9 : i3
# CHECK-NEXT:   %11 = xor %0, %1, %2 : i3
# CHECK-NEXT:   %12 = icmp eq %11, %10 : i1
# CHECK-NEXT: }
