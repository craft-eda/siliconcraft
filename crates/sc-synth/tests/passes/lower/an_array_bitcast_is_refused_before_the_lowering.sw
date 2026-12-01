# RUN: word(lower)
# EXPECT-DIAG: WRD0140
sc.word 1
module "top" {
  %0 = input "a" : i8
  %1 = bitcast %0 : !array<2 x i4>
  %2 = bitcast %1 : i8
  output "o" %2
}
