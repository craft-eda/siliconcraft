# RUN: word(legalize_booth{rows=true, mode="auto"})
# MUTATE: legalize_booth.window_shifted
# MUTATE: legalize_booth.drop_tag
sc.word 1
dp_region #0 "p"
module "top" {
  %0 = input "a" : i8
  %1 = input "b" : i8
  %2 = mul %0, %1 : i8 #0
  output "y" %2
}
# CHECK: sc.word 1
# CHECK-NEXT: dp_region #0 "p"
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "a" : i8
# CHECK-NEXT:   %1 = input "b" : i8
# CHECK-NEXT:   output "y" %82
# CHECK-NEXT:   %2 = extract %1, 0 : i1 #0
# CHECK-NEXT:   %3 = replicate %2, 8 : i8 #0
# CHECK-NEXT:   %4 = extract %1, 1 : i1 #0
# CHECK-NEXT:   %5 = replicate %4, 8 : i8 #0
# CHECK-NEXT:   %6 = xor %0, %5 : i8 #0
# CHECK-NEXT:   %7 = and %3, %6 : i8 #0
# CHECK-NEXT:   %8 = not %2 : i1 #0
# CHECK-NEXT:   %9 = and %4, %8 : i1 #0
# CHECK-NEXT:   %10 = replicate %9, 8 : i8 #0
# CHECK-NEXT:   %11 = extract %6, 0 : i7 #0
# CHECK-NEXT:   %12 = concat %11, %4 : i8 #0
# CHECK-NEXT:   %13 = and %10, %12 : i8 #0
# CHECK-NEXT:   %14 = or %7, %13 : i8 #0
# CHECK-NEXT:   %15 = extract %1, 2 : i1 #0
# CHECK-NEXT:   %16 = xor %15, %4 : i1 #0
# CHECK-NEXT:   %17 = replicate %16, 8 : i8 #0
# CHECK-NEXT:   %18 = extract %1, 3 : i1 #0
# CHECK-NEXT:   %19 = replicate %18, 8 : i8 #0
# CHECK-NEXT:   %20 = xor %0, %19 : i8 #0
# CHECK-NEXT:   %21 = and %17, %20 : i8 #0
# CHECK-NEXT:   %22 = not %15 : i1 #0
# CHECK-NEXT:   %23 = and %18, %22 : i1 #0
# CHECK-NEXT:   %24 = not %4 : i1 #0
# CHECK-NEXT:   %25 = and %23, %24 : i1 #0
# CHECK-NEXT:   %26 = not %18 : i1 #0
# CHECK-NEXT:   %27 = and %26, %15 : i1 #0
# CHECK-NEXT:   %28 = and %27, %4 : i1 #0
# CHECK-NEXT:   %29 = or %25, %28 : i1 #0
# CHECK-NEXT:   %30 = replicate %29, 8 : i8 #0
# CHECK-NEXT:   %31 = extract %20, 0 : i7 #0
# CHECK-NEXT:   %32 = concat %31, %18 : i8 #0
# CHECK-NEXT:   %33 = and %30, %32 : i8 #0
# CHECK-NEXT:   %34 = or %21, %33 : i8 #0
# CHECK-NEXT:   %35 = and %15, %4 : i1 #0
# CHECK-NEXT:   %36 = not %35 : i1 #0
# CHECK-NEXT:   %37 = and %18, %36 : i1 #0
# CHECK-NEXT:   %38 = extract %1, 4 : i1 #0
# CHECK-NEXT:   %39 = xor %38, %18 : i1 #0
# CHECK-NEXT:   %40 = replicate %39, 8 : i8 #0
# CHECK-NEXT:   %41 = extract %1, 5 : i1 #0
# CHECK-NEXT:   %42 = replicate %41, 8 : i8 #0
# CHECK-NEXT:   %43 = xor %0, %42 : i8 #0
# CHECK-NEXT:   %44 = and %40, %43 : i8 #0
# CHECK-NEXT:   %45 = not %38 : i1 #0
# CHECK-NEXT:   %46 = and %41, %45 : i1 #0
# CHECK-NEXT:   %47 = and %46, %26 : i1 #0
# CHECK-NEXT:   %48 = not %41 : i1 #0
# CHECK-NEXT:   %49 = and %48, %38 : i1 #0
# CHECK-NEXT:   %50 = and %49, %18 : i1 #0
# CHECK-NEXT:   %51 = or %47, %50 : i1 #0
# CHECK-NEXT:   %52 = replicate %51, 8 : i8 #0
# CHECK-NEXT:   %53 = extract %43, 0 : i7 #0
# CHECK-NEXT:   %54 = concat %53, %41 : i8 #0
# CHECK-NEXT:   %55 = and %52, %54 : i8 #0
# CHECK-NEXT:   %56 = or %44, %55 : i8 #0
# CHECK-NEXT:   %57 = and %38, %18 : i1 #0
# CHECK-NEXT:   %58 = not %57 : i1 #0
# CHECK-NEXT:   %59 = and %41, %58 : i1 #0
# CHECK-NEXT:   %60 = extract %1, 6 : i1 #0
# CHECK-NEXT:   %61 = xor %60, %41 : i1 #0
# CHECK-NEXT:   %62 = replicate %61, 8 : i8 #0
# CHECK-NEXT:   %63 = extract %1, 7 : i1 #0
# CHECK-NEXT:   %64 = replicate %63, 8 : i8 #0
# CHECK-NEXT:   %65 = xor %0, %64 : i8 #0
# CHECK-NEXT:   %66 = and %62, %65 : i8 #0
# CHECK-NEXT:   %67 = not %60 : i1 #0
# CHECK-NEXT:   %68 = and %63, %67 : i1 #0
# CHECK-NEXT:   %69 = and %68, %48 : i1 #0
# CHECK-NEXT:   %70 = not %63 : i1 #0
# CHECK-NEXT:   %71 = and %70, %60 : i1 #0
# CHECK-NEXT:   %72 = and %71, %41 : i1 #0
# CHECK-NEXT:   %73 = or %69, %72 : i1 #0
# CHECK-NEXT:   %74 = replicate %73, 8 : i8 #0
# CHECK-NEXT:   %75 = extract %65, 0 : i7 #0
# CHECK-NEXT:   %76 = concat %75, %63 : i8 #0
# CHECK-NEXT:   %77 = and %74, %76 : i8 #0
# CHECK-NEXT:   %78 = or %66, %77 : i8 #0
# CHECK-NEXT:   %79 = and %60, %41 : i1 #0
# CHECK-NEXT:   %80 = not %79 : i1 #0
# CHECK-NEXT:   %81 = and %63, %80 : i1 #0
# CHECK-NEXT:   %82 = macc add %14, add %4 zext, add %34 shl 2, add %37 zext shl 2, add %56 shl 4, add %59 zext shl 4, add %78 shl 6, add %81 zext shl 6 : i8 #0
# CHECK-NEXT: }
