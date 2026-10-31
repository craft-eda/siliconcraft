// for with a declared loop variable, while with compound step, repeat (IEEE 1800-2023 12.7).
module loop_unrolled (
  input logic [7:0] a, output logic [7:0] y, output logic [7:0] z, output logic [7:0] r
);
  always_comb begin
    y = '0;
    for (int i = 0; i < 4; i++) y[i] = a[i] ^ a[i+4];
  end
  always_comb begin
    int j;
    z = '0;
    j = 0;
    while (j < 3) begin z[j] = a[j]; j += 1; end
  end
  always_comb begin
    r = a;
    repeat (2) r = r + 8'd1;
  end
endmodule
