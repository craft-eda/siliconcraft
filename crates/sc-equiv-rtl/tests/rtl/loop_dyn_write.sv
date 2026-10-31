// The loop variable is written under a condition that is not a constant: its value is unknown.
module loop_dyn_write (input logic c, input logic [3:0] a, output logic [3:0] y);
  always_comb begin
    y = '0;
    for (int i = 0; i < 4; i++) begin
      if (c) i = i + 1;
      y[0] = a[i];
    end
  end
endmodule
