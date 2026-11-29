# RUN: word(canonicalise{arms=3})
# EXPECT-DIAG: SYN1504
sc.word 1
module "top" {
  %0 = input "a" : i4
  output "o0" %0
}
