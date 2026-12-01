# RUN: word(lower)
# EXPECT-DIAG: WRD0140
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "i" : i1
  %2 = array_create %0, %0 : !array<2 x i4>
  %3 = array_get %2, %1 : i4
  output "o" %3
}
