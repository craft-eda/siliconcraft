# RUN: word(lower)
# EXPECT-DIAG: WRD0121
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "d" : i4
  %2 = reg "q[1:0]" %0, %1 : i4
  output "q" %2
}
