# RUN: word(expand_shiftx)
# EXPECT-DIAG: SYN1707
sc.word 1
module "top" {
  %0 = input "a" : i8
  %1 = input "s" : i3
  %2 = shiftx %0, %1 : i2
  output "o" %2
}
