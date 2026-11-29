# RUN: word(modules(narrow))
# EXPECT-DIAG: SYN1505
sc.word 1
module "top" {
  %0 = input "a" : i4
  output "o0" %0
}
