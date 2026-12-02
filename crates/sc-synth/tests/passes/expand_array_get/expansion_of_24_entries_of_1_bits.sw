# RUN: word(expand_array_get)
sc.word 1
module "top" {
  %0 = input "e0" : i1
  %1 = input "e1" : i1
  %2 = input "e2" : i1
  %3 = input "e3" : i1
  %4 = input "e4" : i1
  %5 = input "e5" : i1
  %6 = input "e6" : i1
  %7 = input "e7" : i1
  %8 = input "e8" : i1
  %9 = input "e9" : i1
  %10 = input "e10" : i1
  %11 = input "e11" : i1
  %12 = input "e12" : i1
  %13 = input "e13" : i1
  %14 = input "e14" : i1
  %15 = input "e15" : i1
  %16 = input "e16" : i1
  %17 = input "e17" : i1
  %18 = input "e18" : i1
  %19 = input "e19" : i1
  %20 = input "e20" : i1
  %21 = input "e21" : i1
  %22 = input "e22" : i1
  %23 = input "e23" : i1
  %24 = array_create %0, %1, %2, %3, %4, %5, %6, %7, %8, %9, %10, %11, %12, %13, %14, %15, %16, %17, %18, %19, %20, %21, %22, %23 : !array<24 x i1>
  %25 = input "i" : i5
  %26 = array_get %24, %25 : i1 anchor 0
  output "o" %26
}
# CHECK: sc.word 1
# CHECK-NEXT: module "top" {
# CHECK-NEXT:   %0 = input "e0" : i1
# CHECK-NEXT:   %1 = input "e1" : i1
# CHECK-NEXT:   %2 = input "e2" : i1
# CHECK-NEXT:   %3 = input "e3" : i1
# CHECK-NEXT:   %4 = input "e4" : i1
# CHECK-NEXT:   %5 = input "e5" : i1
# CHECK-NEXT:   %6 = input "e6" : i1
# CHECK-NEXT:   %7 = input "e7" : i1
# CHECK-NEXT:   %8 = input "e8" : i1
# CHECK-NEXT:   %9 = input "e9" : i1
# CHECK-NEXT:   %10 = input "e10" : i1
# CHECK-NEXT:   %11 = input "e11" : i1
# CHECK-NEXT:   %12 = input "e12" : i1
# CHECK-NEXT:   %13 = input "e13" : i1
# CHECK-NEXT:   %14 = input "e14" : i1
# CHECK-NEXT:   %15 = input "e15" : i1
# CHECK-NEXT:   %16 = input "e16" : i1
# CHECK-NEXT:   %17 = input "e17" : i1
# CHECK-NEXT:   %18 = input "e18" : i1
# CHECK-NEXT:   %19 = input "e19" : i1
# CHECK-NEXT:   %20 = input "e20" : i1
# CHECK-NEXT:   %21 = input "e21" : i1
# CHECK-NEXT:   %22 = input "e22" : i1
# CHECK-NEXT:   %23 = input "e23" : i1
# CHECK-NEXT:   %24 = input "i" : i5
# CHECK-NEXT:   output "o" %54
# CHECK-NEXT:   %25 = extract %24, 4 : i1
# CHECK-NEXT:   %26 = extract %24, 3 : i1
# CHECK-NEXT:   %27 = undef : i1 anchor 0 pad 0
# CHECK-NEXT:   %28 = extract %24, 2 : i1
# CHECK-NEXT:   %29 = extract %24, 1 : i1
# CHECK-NEXT:   %30 = extract %24, 0 : i1
# CHECK-NEXT:   %31 = mux %30, %23, %22 : i1
# CHECK-NEXT:   %32 = mux %30, %21, %20 : i1
# CHECK-NEXT:   %33 = mux %29, %31, %32 : i1
# CHECK-NEXT:   %34 = mux %30, %19, %18 : i1
# CHECK-NEXT:   %35 = mux %30, %17, %16 : i1
# CHECK-NEXT:   %36 = mux %29, %34, %35 : i1
# CHECK-NEXT:   %37 = mux %28, %33, %36 : i1
# CHECK-NEXT:   %38 = mux %26, %27, %37 : i1
# CHECK-NEXT:   %39 = mux %30, %15, %14 : i1
# CHECK-NEXT:   %40 = mux %30, %13, %12 : i1
# CHECK-NEXT:   %41 = mux %29, %39, %40 : i1
# CHECK-NEXT:   %42 = mux %30, %11, %10 : i1
# CHECK-NEXT:   %43 = mux %30, %9, %8 : i1
# CHECK-NEXT:   %44 = mux %29, %42, %43 : i1
# CHECK-NEXT:   %45 = mux %28, %41, %44 : i1
# CHECK-NEXT:   %46 = mux %30, %7, %6 : i1
# CHECK-NEXT:   %47 = mux %30, %5, %4 : i1
# CHECK-NEXT:   %48 = mux %29, %46, %47 : i1
# CHECK-NEXT:   %49 = mux %30, %3, %2 : i1
# CHECK-NEXT:   %50 = mux %30, %1, %0 : i1
# CHECK-NEXT:   %51 = mux %29, %49, %50 : i1
# CHECK-NEXT:   %52 = mux %28, %48, %51 : i1
# CHECK-NEXT:   %53 = mux %26, %45, %52 : i1
# CHECK-NEXT:   %54 = mux %25, %38, %53 : i1
# CHECK-NEXT: }
