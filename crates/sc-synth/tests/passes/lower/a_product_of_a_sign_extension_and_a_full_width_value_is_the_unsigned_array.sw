# RUN: word(lower)
sc.word 1
module "top" {
  %0 = input "a" : i3
  %1 = input "b" : i6
  %2 = sext %0 : i6
  %3 = mul %2, %1 : i6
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
# CHECK-NEXT:   %7 = input "b" 3
# CHECK-NEXT:   %8 = input "b" 4
# CHECK-NEXT:   %9 = input "b" 5
# CHECK-NEXT:   %10 = and %1, %4
# CHECK-NEXT:   %11 = and %1, %5
# CHECK-NEXT:   %12 = and %1, %6
# CHECK-NEXT:   %13 = and %1, %7
# CHECK-NEXT:   %14 = and %1, %8
# CHECK-NEXT:   %15 = and %1, %9
# CHECK-NEXT:   %16 = and %2, %4
# CHECK-NEXT:   %17 = and %2, %5
# CHECK-NEXT:   %18 = and %2, %6
# CHECK-NEXT:   %19 = and %2, %7
# CHECK-NEXT:   %20 = and %2, %8
# CHECK-NEXT:   %21 = and %3, %4
# CHECK-NEXT:   %22 = and %3, %5
# CHECK-NEXT:   %23 = and %3, %6
# CHECK-NEXT:   %24 = and %3, %7
# CHECK-NEXT:   %25 = xor %14, %19
# CHECK-NEXT:   %26 = and %14, %19
# CHECK-NEXT:   %27 = xor %15, %20
# CHECK-NEXT:   %28 = xor %24, %27
# CHECK-NEXT:   %29 = and %15, %20
# CHECK-NEXT:   %30 = and %24, %27
# CHECK-NEXT:   %31 = and ~%29, ~%30
# CHECK-NEXT:   %32 = xor %22, %23
# CHECK-NEXT:   %33 = and %22, %23
# CHECK-NEXT:   %34 = xor %13, %18
# CHECK-NEXT:   %35 = and %13, %18
# CHECK-NEXT:   %36 = xor %21, %32
# CHECK-NEXT:   %37 = and %21, %32
# CHECK-NEXT:   %38 = and ~%33, ~%37
# CHECK-NEXT:   %39 = xor %21, %26
# CHECK-NEXT:   %40 = xor %28, %39
# CHECK-NEXT:   %41 = and %21, %26
# CHECK-NEXT:   %42 = and %28, %39
# CHECK-NEXT:   %43 = and ~%41, ~%42
# CHECK-NEXT:   %44 = xor %12, %17
# CHECK-NEXT:   %45 = and %12, %17
# CHECK-NEXT:   %46 = xor %21, %22
# CHECK-NEXT:   %47 = xor %34, %46
# CHECK-NEXT:   %48 = and %21, %22
# CHECK-NEXT:   %49 = and %34, %46
# CHECK-NEXT:   %50 = and ~%48, ~%49
# CHECK-NEXT:   %51 = xor %25, %35
# CHECK-NEXT:   %52 = xor %36, %51
# CHECK-NEXT:   %53 = and %25, %35
# CHECK-NEXT:   %54 = and %36, %51
# CHECK-NEXT:   %55 = and ~%53, ~%54
# CHECK-NEXT:   %56 = xor %32, %38
# CHECK-NEXT:   %57 = xor %40, %56
# CHECK-NEXT:   %58 = and %32, ~%38
# CHECK-NEXT:   %59 = and %40, ~%56
# CHECK-NEXT:   %60 = and ~%58, ~%59
# CHECK-NEXT:   %61 = xor %11, %16
# CHECK-NEXT:   %62 = xor %21, %44
# CHECK-NEXT:   %63 = and %11, %16
# CHECK-NEXT:   %64 = xor %62, %63
# CHECK-NEXT:   %65 = xor %45, %47
# CHECK-NEXT:   %66 = and %21, %44
# CHECK-NEXT:   %67 = and %62, %63
# CHECK-NEXT:   %68 = and ~%66, ~%67
# CHECK-NEXT:   %69 = xor %65, %68
# CHECK-NEXT:   %70 = xor %50, %52
# CHECK-NEXT:   %71 = and %45, %47
# CHECK-NEXT:   %72 = and %65, %66
# CHECK-NEXT:   %73 = and ~%71, ~%72
# CHECK-NEXT:   %74 = and %62, %65
# CHECK-NEXT:   %75 = and %63, %74
# CHECK-NEXT:   %76 = and %73, ~%75
# CHECK-NEXT:   %77 = xor %70, %76
# CHECK-NEXT:   %78 = xor %55, %57
# CHECK-NEXT:   %79 = and ~%50, %52
# CHECK-NEXT:   %80 = and ~%70, ~%76
# CHECK-NEXT:   %81 = and ~%79, ~%80
# CHECK-NEXT:   %82 = xor %78, %81
# CHECK-NEXT:   output "y" 0 %10
# CHECK-NEXT:   output "y" 1 %61
# CHECK-NEXT:   output "y" 2 %64
# CHECK-NEXT:   output "y" 3 ~%69
# CHECK-NEXT:   output "y" 4 %77
# CHECK-NEXT:   output "y" 5 ~%82
# CHECK-NEXT: }
