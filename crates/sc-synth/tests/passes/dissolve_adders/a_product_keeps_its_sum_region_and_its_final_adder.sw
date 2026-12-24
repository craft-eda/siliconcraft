# RUN: word(lower),bit(dissolve_adders)
# MUTATE: dissolve_adders.no_role_clause
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = mul %0, %1 : i4
  output "y" %2
}
# CHECK: sc.bit 1
# CHECK-NEXT: dp_region #0 "top.sum0"
# CHECK-NEXT: dp_region #1 "top.add0"
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %1 = input "a" 0
# CHECK-NEXT:   %2 = input "a" 1
# CHECK-NEXT:   %3 = input "a" 2
# CHECK-NEXT:   %4 = input "a" 3
# CHECK-NEXT:   %5 = input "b" 0
# CHECK-NEXT:   %6 = input "b" 1
# CHECK-NEXT:   %7 = input "b" 2
# CHECK-NEXT:   %8 = input "b" 3
# CHECK-NEXT:   %9 = and %1, %5 #0
# CHECK-NEXT:   %10 = and %1, %6 #0
# CHECK-NEXT:   %11 = and %1, %7 #0
# CHECK-NEXT:   %12 = and %1, %8 #0
# CHECK-NEXT:   %13 = and %2, %5 #0
# CHECK-NEXT:   %14 = and %2, %6 #0
# CHECK-NEXT:   %15 = and %2, %7 #0
# CHECK-NEXT:   %16 = and %3, %5 #0
# CHECK-NEXT:   %17 = and %3, %6 #0
# CHECK-NEXT:   %18 = and %4, %5 #0
# CHECK-NEXT:   %19 = xor %12, %15 #0
# CHECK-NEXT:   %20 = and %12, %15 #0
# CHECK-NEXT:   %21 = xor %11, %14 #0
# CHECK-NEXT:   %22 = and %11, %14 #0
# CHECK-NEXT:   %23 = xor %17, %18 #0
# CHECK-NEXT:   %24 = xor %19, %23 #0
# CHECK-NEXT:   %25 = and %17, %18 #0
# CHECK-NEXT:   %26 = and %19, %23 #0
# CHECK-NEXT:   %27 = and ~%25, ~%26 #0
# CHECK-NEXT:   %28 = xor %10, %13 #1
# CHECK-NEXT:   %29 = xor %16, %21 #1
# CHECK-NEXT:   %30 = and %10, %13 #1
# CHECK-NEXT:   %31 = xor %29, %30 #1
# CHECK-NEXT:   %32 = xor %22, %24 #1
# CHECK-NEXT:   %33 = and %16, %21 #1
# CHECK-NEXT:   %34 = and %29, %30 #1
# CHECK-NEXT:   %35 = and ~%33, ~%34 #1
# CHECK-NEXT:   %36 = xor %32, %35 #1
# CHECK-NEXT:   output "y" 0 %9
# CHECK-NEXT:   output "y" 1 %28
# CHECK-NEXT:   output "y" 2 %31
# CHECK-NEXT:   output "y" 3 ~%36
# CHECK-NEXT: }
# CHECK-NEXT: // record top.sum0 Sum parent -
# CHECK-NEXT: // record top.add0 Add parent top.sum0
