# RUN: word(lower)
sc.word 1
module "top" {
  %0 = input "a" : i3
  %1 = input "b" : i3
  %2 = input "c" : i6
  %3 = macc add %0 mul %1 zext, add %2 : i6
  output "y" %3
}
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
# CHECK-NEXT:   %23 = and %15, %17
# CHECK-NEXT:   %24 = xor %18, %20
# CHECK-NEXT:   %25 = and %18, %20
# CHECK-NEXT:   %26 = xor %14, %16
# CHECK-NEXT:   %27 = and %14, %16
# CHECK-NEXT:   %28 = xor %9, %19
# CHECK-NEXT:   %29 = xor %22, %28
# CHECK-NEXT:   %30 = and %9, %19
# CHECK-NEXT:   %31 = and %22, %28
# CHECK-NEXT:   %32 = and ~%30, ~%31
# CHECK-NEXT:   %33 = xor %10, %23
# CHECK-NEXT:   %34 = xor %24, %33
# CHECK-NEXT:   %35 = and %10, %23
# CHECK-NEXT:   %36 = and %24, %33
# CHECK-NEXT:   %37 = and ~%35, ~%36
# CHECK-NEXT:   %38 = xor %11, %21
# CHECK-NEXT:   %39 = xor %25, %38
# CHECK-NEXT:   %40 = and %11, %21
# CHECK-NEXT:   %41 = and %25, %38
# CHECK-NEXT:   %42 = and ~%40, ~%41
# CHECK-NEXT:   %43 = xor %7, %13
# CHECK-NEXT:   %44 = xor %8, %26
# CHECK-NEXT:   %45 = and %7, %13
# CHECK-NEXT:   %46 = xor %44, %45
# CHECK-NEXT:   %47 = xor %27, %29
# CHECK-NEXT:   %48 = and %8, %26
# CHECK-NEXT:   %49 = and %44, %45
# CHECK-NEXT:   %50 = and ~%48, ~%49
# CHECK-NEXT:   %51 = xor %47, %50
# CHECK-NEXT:   %52 = xor %32, %34
# CHECK-NEXT:   %53 = and %27, %29
# CHECK-NEXT:   %54 = and %47, ~%50
# CHECK-NEXT:   %55 = and ~%53, ~%54
# CHECK-NEXT:   %56 = xor %52, %55
# CHECK-NEXT:   %57 = xor %37, %39
# CHECK-NEXT:   %58 = and ~%32, %34
# CHECK-NEXT:   %59 = and ~%52, %53
# CHECK-NEXT:   %60 = and ~%58, ~%59
# CHECK-NEXT:   %61 = and %47, ~%52
# CHECK-NEXT:   %62 = and ~%50, %61
# CHECK-NEXT:   %63 = and %60, ~%62
# CHECK-NEXT:   %64 = xor %57, %63
# CHECK-NEXT:   %65 = xor %12, %42
# CHECK-NEXT:   %66 = and ~%37, %39
# CHECK-NEXT:   %67 = and ~%57, ~%63
# CHECK-NEXT:   %68 = and ~%66, ~%67
# CHECK-NEXT:   %69 = xor %65, %68
# CHECK-NEXT:   output "y" 0 %43
# CHECK-NEXT:   output "y" 1 %46
# CHECK-NEXT:   output "y" 2 ~%51
# CHECK-NEXT:   output "y" 3 %56
# CHECK-NEXT:   output "y" 4 %64
# CHECK-NEXT:   output "y" 5 %69
# CHECK-NEXT: }
