# RUN: word(lower)
sc.word 1
dp_region #0 "r1"
dp_region #1 "r2"
module "top" {
  %0 = input "a" : i1
  %1 = input "b" : i1
  %2 = input "c" : i1
  %3 = and %0, %1 : i1 #0
  %4 = and %0, %1 : i1 #0
  %5 = and %0, %1 : i1 #1
  %6 = and %0, %1 : i1
  %7 = and %0, %2 : i1 #0
  output "o0" %3
  output "o1" %4
  output "o2" %5
  output "o3" %6
  output "o4" %7
}
# CHECK: sc.bit 1
# CHECK-NEXT: dp_region #0 "r1"
# CHECK-NEXT: dp_region #1 "r2"
# CHECK-NEXT: module "top" {
# CHECK:   %4 = and %1, %2 #0
# CHECK-NEXT:   %5 = and %1, %2 #1
# CHECK-NEXT:   %6 = and %1, %2
# CHECK-NEXT:   %7 = and %1, %3 #0
# CHECK-NEXT:   output "o0" 0 %4
# CHECK-NEXT:   output "o1" 0 %4
# CHECK-NEXT:   output "o2" 0 %5
# CHECK-NEXT:   output "o3" 0 %6
# CHECK-NEXT:   output "o4" 0 %7
# CHECK-NEXT: }
