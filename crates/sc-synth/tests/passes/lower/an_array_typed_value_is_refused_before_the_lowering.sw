# RUN: word(lower)
# EXPECT-DIAG: WRD0140
sc.word 1
module "top" {
  %0 = input "a" : i1
  %1 = const 0xff : !array<2 x i4>
  %2 = freeze %1 : !array<2 x i4>
  output "o" %0
}
