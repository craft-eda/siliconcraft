# RUN: word(refine_undef)
# EXPECT-DIAG: WRD0157
sc.word 1
module "top" {
  %0 = input "s" : i1
  %1 = input "a" : i2
  %2 = undef : i2 anchor 0
  %3 = mux %0, %1, %2 : i2
  %4 = undef : i2 anchor 0
  %5 = add %1, %4 : i2
  output "o" %3
  output "p" %5
}
