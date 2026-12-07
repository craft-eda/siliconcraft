# RUN: word(lower)
sc.word 1
module "top" {
  %0 = input "a" : i3
  %1 = input "b" : i3
  %2 = input "c" : i6
  %3 = macc add %0 mul %1 sext, add %2 : i6
  output "y" %3
}
# MUTATE: lower.product_ext_ignored
# CHECK: sc.bit 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %1 = input "a" 0
# CHECK-NEXT:   %2 = input "a" 1
# CHECK-NEXT:   %3 = input "a" 2
# CHECK-NEXT:   %4 = input "b" 0
# CHECK-NEXT:   %5 = input "b" 1
# CHECK-NEXT:   %6 = input "b" 2
# CHECK-NEXT:   %7 = input "c" 0
# CHECK-NEXT:   %8 = input "c" 1
# CHECK-NEXT:   %9 = input "c" 2
# CHECK-NEXT:   %10 = input "c" 3
# CHECK-NEXT:   %11 = input "c" 4
# CHECK-NEXT:   %12 = input "c" 5
# CHECK-NEXT:   %13 = and %1, %4
# CHECK-NEXT:   %14 = and %1, %5
# CHECK-NEXT:   %15 = and %1, %6
# CHECK-NEXT:   %16 = and %2, %4
# CHECK-NEXT:   %17 = and %2, %5
# CHECK-NEXT:   %18 = and %2, %6
# CHECK-NEXT:   %19 = and %3, %4
# CHECK-NEXT:   %20 = and %3, %5
# CHECK-NEXT:   %21 = and %3, %6
# CHECK-NEXT:   %22 = xor %15, %17
# CHECK-NEXT:   %23 = and ~%15, %17
# CHECK-NEXT:   %24 = xor %18, %20
# CHECK-NEXT:   %25 = xor %10, %24
# CHECK-NEXT:   %26 = and ~%18, ~%20
# CHECK-NEXT:   %27 = and %10, %24
# CHECK-NEXT:   %28 = and ~%26, ~%27
# CHECK-NEXT:   %29 = xor %14, %16
# CHECK-NEXT:   %30 = and %14, %16
# CHECK-NEXT:   %31 = xor %9, %19
# CHECK-NEXT:   %32 = xor %22, %31
# CHECK-NEXT:   %33 = and %9, ~%19
# CHECK-NEXT:   %34 = and ~%22, ~%31
# CHECK-NEXT:   %35 = and ~%33, ~%34
# CHECK-NEXT:   %36 = xor %23, %25
# CHECK-NEXT:   %37 = and ~%23, %25
# CHECK-NEXT:   %38 = and ~%23, ~%37
# CHECK-NEXT:   %39 = xor %11, %21
# CHECK-NEXT:   %40 = xor %28, %39
# CHECK-NEXT:   %41 = and %11, %21
# CHECK-NEXT:   %42 = and ~%28, %39
# CHECK-NEXT:   %43 = and ~%41, ~%42
# CHECK-NEXT:   %44 = xor %7, %13
# CHECK-NEXT:   %45 = xor %8, %29
# CHECK-NEXT:   %46 = and %7, %13
# CHECK-NEXT:   %47 = xor %45, %46
# CHECK-NEXT:   %48 = xor %30, %32
# CHECK-NEXT:   %49 = and %8, %29
# CHECK-NEXT:   %50 = and %45, %46
# CHECK-NEXT:   %51 = and ~%49, ~%50
# CHECK-NEXT:   %52 = xor %48, %51
# CHECK-NEXT:   %53 = xor %35, %36
# CHECK-NEXT:   %54 = and %30, %32
# CHECK-NEXT:   %55 = and %48, ~%51
# CHECK-NEXT:   %56 = and ~%54, ~%55
# CHECK-NEXT:   %57 = xor %53, %56
# CHECK-NEXT:   %58 = xor %38, %40
# CHECK-NEXT:   %59 = and ~%35, ~%36
# CHECK-NEXT:   %60 = and %53, %54
# CHECK-NEXT:   %61 = and ~%59, ~%60
# CHECK-NEXT:   %62 = and %48, %53
# CHECK-NEXT:   %63 = and ~%51, %62
# CHECK-NEXT:   %64 = and %61, ~%63
# CHECK-NEXT:   %65 = xor %58, %64
# CHECK-NEXT:   %66 = xor %12, %43
# CHECK-NEXT:   %67 = and ~%38, ~%40
# CHECK-NEXT:   %68 = and %58, ~%64
# CHECK-NEXT:   %69 = and ~%67, ~%68
# CHECK-NEXT:   %70 = xor %66, %69
# CHECK-NEXT:   output "y" 0 %44
# CHECK-NEXT:   output "y" 1 %47
# CHECK-NEXT:   output "y" 2 ~%52
# CHECK-NEXT:   output "y" 3 ~%57
# CHECK-NEXT:   output "y" 4 ~%65
# CHECK-NEXT:   output "y" 5 ~%70
# CHECK-NEXT: }
