# RUN: word(lower)
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = reg "q" %0, %2 : i1
  %2 = not %1 : i1
  output "q" %1
}
# CHECK: sc.bit 1
# CHECK-NEXT: module "top" {
# CHECK:   %2 = dff "q" clk %1 d ~%2
# CHECK: }
