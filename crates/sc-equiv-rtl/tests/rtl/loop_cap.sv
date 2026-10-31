module loop_cap (input logic a, output logic y);
  always_comb begin
    y = a;
    for (int i = 0; i < 10; i++) y = ~y;
  end
endmodule
