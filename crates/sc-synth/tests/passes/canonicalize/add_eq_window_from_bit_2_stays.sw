# RUN: word(canonicalize{add_eq_shared=true})
sc.word 1
module "top" {
  %0 = input "a" : i5
  %1 = input "b" : i5
  %2 = const 0x0 : i3
  %3 = add %0, %1 : i5
  %4 = extract %3, 2 : i3
  %5 = icmp eq %4, %2 : i1
  output "o0" %5
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i5
# CHECK-NEXT:   %1 = input "b" : i5
# CHECK-NEXT:   %2 = const 0x0 : i3
# CHECK-NEXT:   %3 = add %0, %1 : i5
# CHECK-NEXT:   %4 = extract %3, 2 : i3
# CHECK-NEXT:   %5 = icmp eq %4, %2 : i1
# CHECK-NEXT:   output "o0" %5
# CHECK-NEXT: }
