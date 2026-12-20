# RUN: word(canonicalize)
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = input "c" : i1
  %3 = const 0x9 : i4
  %4 = add %0, %1 : i4
  %5 = zext %2 : i4
  %6 = add %4, %5 : i4
  %7 = icmp eq %6, %3 : i1
  output "o0" %7
  output "o1" %4
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i4
# CHECK-NEXT:   %1 = input "b" : i4
# CHECK-NEXT:   %2 = input "c" : i1
# CHECK-NEXT:   output "o0" %15
# CHECK-NEXT:   output "o1" %4
# CHECK-NEXT:   %3 = const 0x9 : i4
# CHECK-NEXT:   %4 = add %0, %1 : i4
# CHECK-NEXT:   %5 = zext %2 : i4
# CHECK-NEXT:   %6 = and %4, %5 : i4
# CHECK-NEXT:   %7 = or %4, %5 : i4
# CHECK-NEXT:   %8 = const 0x6 : i4
# CHECK-NEXT:   %9 = and %7, %8 : i4
# CHECK-NEXT:   %10 = or %6, %9 : i4
# CHECK-NEXT:   %11 = extract %10, 0 : i3
# CHECK-NEXT:   %12 = const 0x0 : i1
# CHECK-NEXT:   %13 = concat %11, %12 : i4
# CHECK-NEXT:   %14 = xor %4, %5, %3 : i4
# CHECK-NEXT:   %15 = icmp eq %14, %13 : i1
# CHECK-NEXT: }
