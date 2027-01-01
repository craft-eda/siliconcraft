# RUN: word(expand_booth{rows=true, min_saved_stages=0})
sc.word 1
module "top" {
  %0 = input "a" : i8
  %1 = const 0x5b : i8
  %2 = zext %0 : i16
  %3 = zext %1 : i16
  %4 = mul %2, %3 : i16
  output "y" %4
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i8
# CHECK-NEXT:   %1 = const 0x5b : i8
# CHECK-NEXT:   %2 = zext %0 : i16
# CHECK-NEXT:   %3 = zext %1 : i16
# CHECK-NEXT:   %4 = mul %2, %3 : i16
# CHECK-NEXT:   output "y" %4
# CHECK-NEXT: }
