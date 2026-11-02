// foreach over a packed range counts from the left bound; break leaves the loop, continue skips.
module loop_foreach (input logic [7:0] a, output logic [7:0] v, output logic [7:0] w);
  always_comb begin
    v = '0;
    foreach (a[m]) begin
      if (m == 3) break;
      if (m == 6) continue;
      v[m] = a[m];
    end
  end
  always_comb begin
    w = '0;
    for (int i = 0; i < 8; i++) begin
      if (i == 5) break;
      w[i] = a[i];
    end
  end
endmodule
