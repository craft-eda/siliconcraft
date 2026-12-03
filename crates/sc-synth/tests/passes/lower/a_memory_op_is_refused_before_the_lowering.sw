# RUN: word(lower)
# EXPECT-DIAG: WRD0140
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "a" : i2
  %2 = input "d" : i8
  %3 = memory "mem[0:3][7:0]" keep : !array<4 x i8>
  write_port %3, %0, %1, %0, %2, %2 prio 0
  %4 = read_port %3, %1 : i8
  output "r" %4
}
