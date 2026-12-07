# RUN: word(lower)
sc.word 1
module "top" {
  %0 = input "a" : i3
  %1 = input "b" : i3
  %2 = extract %0, 2 : i1
  %3 = replicate %2, 3 : i3
  %4 = concat %3, %0 : i6
  %5 = extract %1, 2 : i1
  %6 = replicate %5, 3 : i3
  %7 = concat %6, %1 : i6
  %8 = mul %4, %7 : i6
  output "y" %8
}
# CHECK: sc.bit 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %1 = input "a" 0
# CHECK-NEXT:   %2 = input "a" 1
# CHECK-NEXT:   %3 = input "a" 2
# CHECK-NEXT:   %4 = input "b" 0
# CHECK-NEXT:   %5 = input "b" 1
# CHECK-NEXT:   %6 = input "b" 2
# CHECK-NEXT:   %7 = and %1, %4
# CHECK-NEXT:   %8 = and %1, %5
# CHECK-NEXT:   %9 = and %1, %6
# CHECK-NEXT:   %10 = and %2, %4
# CHECK-NEXT:   %11 = and %2, %5
# CHECK-NEXT:   %12 = and %2, %6
# CHECK-NEXT:   %13 = and %3, %4
# CHECK-NEXT:   %14 = and %3, %5
# CHECK-NEXT:   %15 = and %3, %6
# CHECK-NEXT:   %16 = xor %9, %12
# CHECK-NEXT:   %17 = and %9, %12
# CHECK-NEXT:   %18 = xor %15, %16
# CHECK-NEXT:   %19 = and %15, %16
# CHECK-NEXT:   %20 = and ~%17, ~%19
# CHECK-NEXT:   %21 = xor %14, %15
# CHECK-NEXT:   %22 = and %14, %15
# CHECK-NEXT:   %23 = xor %13, %21
# CHECK-NEXT:   %24 = and %13, %21
# CHECK-NEXT:   %25 = and ~%22, ~%24
# CHECK-NEXT:   %26 = xor %13, %17
# CHECK-NEXT:   %27 = xor %18, %26
# CHECK-NEXT:   %28 = and %13, %17
# CHECK-NEXT:   %29 = and %18, %26
# CHECK-NEXT:   %30 = and ~%28, ~%29
# CHECK-NEXT:   %31 = xor %9, %11
# CHECK-NEXT:   %32 = and %9, %11
# CHECK-NEXT:   %33 = xor %13, %14
# CHECK-NEXT:   %34 = xor %16, %33
# CHECK-NEXT:   %35 = and %13, %14
# CHECK-NEXT:   %36 = and %16, %33
# CHECK-NEXT:   %37 = and ~%35, ~%36
# CHECK-NEXT:   %38 = xor %16, %17
# CHECK-NEXT:   %39 = xor %23, %38
# CHECK-NEXT:   %40 = and %16, %17
# CHECK-NEXT:   %41 = and %23, %38
# CHECK-NEXT:   %42 = and ~%40, ~%41
# CHECK-NEXT:   %43 = xor %21, %25
# CHECK-NEXT:   %44 = xor %27, %43
# CHECK-NEXT:   %45 = and %21, ~%25
# CHECK-NEXT:   %46 = and %27, ~%43
# CHECK-NEXT:   %47 = and ~%45, ~%46
# CHECK-NEXT:   %48 = xor %8, %10
# CHECK-NEXT:   %49 = xor %13, %31
# CHECK-NEXT:   %50 = and %8, %10
# CHECK-NEXT:   %51 = xor %49, %50
# CHECK-NEXT:   %52 = xor %32, %34
# CHECK-NEXT:   %53 = and %13, %31
# CHECK-NEXT:   %54 = and %49, %50
# CHECK-NEXT:   %55 = and ~%53, ~%54
# CHECK-NEXT:   %56 = xor %52, %55
# CHECK-NEXT:   %57 = xor %37, %39
# CHECK-NEXT:   %58 = and %32, %34
# CHECK-NEXT:   %59 = and %52, %53
# CHECK-NEXT:   %60 = and ~%58, ~%59
# CHECK-NEXT:   %61 = and %49, %52
# CHECK-NEXT:   %62 = and %50, %61
# CHECK-NEXT:   %63 = and %60, ~%62
# CHECK-NEXT:   %64 = xor %57, %63
# CHECK-NEXT:   %65 = xor %42, %44
# CHECK-NEXT:   %66 = and ~%37, %39
# CHECK-NEXT:   %67 = and ~%57, ~%63
# CHECK-NEXT:   %68 = and ~%66, ~%67
# CHECK-NEXT:   %69 = xor %65, %68
# CHECK-NEXT:   output "y" 0 %7
# CHECK-NEXT:   output "y" 1 %48
# CHECK-NEXT:   output "y" 2 %51
# CHECK-NEXT:   output "y" 3 ~%56
# CHECK-NEXT:   output "y" 4 %64
# CHECK-NEXT:   output "y" 5 ~%69
# CHECK-NEXT: }
