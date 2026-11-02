module loop_endless (input logic a, output logic y);
  always_comb begin
    y = a;
    while (1) y = ~y;
  end
endmodule
