# RUN: word(lower)
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = sext %0 : i6
  %3 = sext %1 : i6
  %4 = mul %2, %3 : i6
  output "y" %4
}
# MUTATE: lower.product_ext_ignored
# CHECK: sc.bit 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %1 = input "a" 0
# CHECK-NEXT:   %2 = input "a" 1
# CHECK-NEXT:   %3 = input "a" 2
# CHECK-NEXT:   %4 = input "a" 3
# CHECK-NEXT:   %5 = input "b" 0
# CHECK-NEXT:   %6 = input "b" 1
# CHECK-NEXT:   %7 = input "b" 2
# CHECK-NEXT:   %8 = input "b" 3
# CHECK-NEXT:   %9 = and %1, %5
# CHECK-NEXT:   %10 = and %1, %6
# CHECK-NEXT:   %11 = and %1, %7
# CHECK-NEXT:   %12 = and %1, %8
# CHECK-NEXT:   %13 = and %2, %5
# CHECK-NEXT:   %14 = and %2, %6
# CHECK-NEXT:   %15 = and %2, %7
# CHECK-NEXT:   %16 = and %2, %8
# CHECK-NEXT:   %17 = and %3, %5
# CHECK-NEXT:   %18 = and %3, %6
# CHECK-NEXT:   %19 = and %3, %7
# CHECK-NEXT:   %20 = and %3, %8
# CHECK-NEXT:   %21 = and %4, %5
# CHECK-NEXT:   %22 = and %4, %6
# CHECK-NEXT:   %23 = and %4, %7
# CHECK-NEXT:   %24 = xor %12, %15
# CHECK-NEXT:   %25 = and ~%12, %15
# CHECK-NEXT:   %26 = xor %16, %19
# CHECK-NEXT:   %27 = xor %22, %26
# CHECK-NEXT:   %28 = and ~%16, %19
# CHECK-NEXT:   %29 = and ~%22, ~%26
# CHECK-NEXT:   %30 = and ~%28, ~%29
# CHECK-NEXT:   %31 = xor %11, %14
# CHECK-NEXT:   %32 = and %11, %14
# CHECK-NEXT:   %33 = xor %18, %21
# CHECK-NEXT:   %34 = xor %24, %33
# CHECK-NEXT:   %35 = and %18, ~%21
# CHECK-NEXT:   %36 = and ~%24, ~%33
# CHECK-NEXT:   %37 = and ~%35, ~%36
# CHECK-NEXT:   %38 = xor %25, %27
# CHECK-NEXT:   %39 = and ~%25, %27
# CHECK-NEXT:   %40 = and ~%25, ~%39
# CHECK-NEXT:   %41 = xor %20, %23
# CHECK-NEXT:   %42 = xor %30, %41
# CHECK-NEXT:   %43 = and ~%20, ~%23
# CHECK-NEXT:   %44 = and ~%30, %41
# CHECK-NEXT:   %45 = and ~%43, ~%44
# CHECK-NEXT:   %46 = xor %10, %13
# CHECK-NEXT:   %47 = xor %17, %31
# CHECK-NEXT:   %48 = and %10, %13
# CHECK-NEXT:   %49 = xor %47, %48
# CHECK-NEXT:   %50 = xor %32, %34
# CHECK-NEXT:   %51 = and %17, %31
# CHECK-NEXT:   %52 = and %47, %48
# CHECK-NEXT:   %53 = and ~%51, ~%52
# CHECK-NEXT:   %54 = xor %50, %53
# CHECK-NEXT:   %55 = xor %37, %38
# CHECK-NEXT:   %56 = and %32, %34
# CHECK-NEXT:   %57 = and %50, %51
# CHECK-NEXT:   %58 = and ~%56, ~%57
# CHECK-NEXT:   %59 = and %47, %50
# CHECK-NEXT:   %60 = and %48, %59
# CHECK-NEXT:   %61 = and %58, ~%60
# CHECK-NEXT:   %62 = xor %55, %61
# CHECK-NEXT:   %63 = xor %40, %42
# CHECK-NEXT:   %64 = and ~%37, ~%38
# CHECK-NEXT:   %65 = and %55, ~%61
# CHECK-NEXT:   %66 = and ~%64, ~%65
# CHECK-NEXT:   %67 = xor %63, %66
# CHECK-NEXT:   output "y" 0 %9
# CHECK-NEXT:   output "y" 1 %46
# CHECK-NEXT:   output "y" 2 %49
# CHECK-NEXT:   output "y" 3 ~%54
# CHECK-NEXT:   output "y" 4 ~%62
# CHECK-NEXT:   output "y" 5 ~%67
# CHECK-NEXT: }
