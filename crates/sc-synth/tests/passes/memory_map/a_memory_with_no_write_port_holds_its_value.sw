# RUN: word(memory_map)
sc.word 1
module "top" {
  %0 = input "ra" : i1
  %1 = memory "m[0:1][1:0]" : !array<2 x i2>
  %2 = read_port %1, %0 : i2 anchor 0
  output "o" %2
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "ra" : i1
# CHECK-NEXT:   output "o" %3
# CHECK-NEXT:   %1 = const 0x0 : i1
# CHECK-NEXT:   %2 = reg "m[0:1][1:0]" %1, %2 : !array<2 x i2>
# CHECK-NEXT:   %3 = array_get %2, %0 : i2 anchor 0
# CHECK-NEXT: }
