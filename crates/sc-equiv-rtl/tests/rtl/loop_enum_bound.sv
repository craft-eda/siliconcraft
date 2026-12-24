// The bounds are named values of an enum (IEEE 1800-2023 6.19).
module loop_enum_bound (input logic [3:0] a, output logic [3:0] y);
  typedef enum int unsigned { First = 0, Low = First + 1, End = 4 } idx_e;
  always_comb begin
    y = '0;
    for (int unsigned i = Low + 1; i < End; i++) y[i] = a[i];
  end
endmodule
