# RUN: word(expand_array_get)
# EXPECT-DIAG: SYN1707
sc.word 1
module "top" {
  %0 = input "e0" : i2
  %1 = input "e1" : i2
  %2 = input "e2" : i2
  %3 = input "e3" : i2
  %4 = array_create %0, %1, %2, %3 : !array<4 x i2>
  %5 = input "i" : i2
  %6 = array_get %4, %5 : i2
  output "o" %6
}
