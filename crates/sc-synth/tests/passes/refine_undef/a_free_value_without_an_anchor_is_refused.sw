# RUN: word(refine_undef)
# EXPECT-DIAG: SYN1725
sc.word 1
module "top" {
  %0 = undef : i2
  output "o" %0
}
