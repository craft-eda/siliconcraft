# RUN: word(canonicalize{add_eq_shared=true})
sc.word 1
module "top" {
  %0 = input "a" : i3
  %1 = input "b" : i3
  %2 = input "k" : i3
  %3 = add %0, %1 : i3
  %4 = icmp eq %3, %2 : i1
  output "o0" %4
  output "o1" %3
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i3
# CHECK-NEXT:   %1 = input "b" : i3
# CHECK-NEXT:   %2 = input "k" : i3
# CHECK-NEXT:   output "o0" %13
# CHECK-NEXT:   output "o1" %3
# CHECK-NEXT:   %3 = add %0, %1 : i3
# CHECK-NEXT:   %4 = and %0, %1 : i3
# CHECK-NEXT:   %5 = or %0, %1 : i3
# CHECK-NEXT:   %6 = not %2 : i3
# CHECK-NEXT:   %7 = and %5, %6 : i3
# CHECK-NEXT:   %8 = or %4, %7 : i3
# CHECK-NEXT:   %9 = extract %8, 0 : i2
# CHECK-NEXT:   %10 = const 0x0 : i1
# CHECK-NEXT:   %11 = concat %9, %10 : i3
# CHECK-NEXT:   %12 = xor %0, %1, %2 : i3
# CHECK-NEXT:   %13 = icmp eq %12, %11 : i1
# CHECK-NEXT: }
