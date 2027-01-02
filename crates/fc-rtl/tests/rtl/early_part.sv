// A read of a bit of a variable of which only another bit is assigned.
module early_part (input logic a, input logic b, output logic [1:0] y, output logic z);
  always_comb begin
    y[0] = a;
    z = y[1];
    y[1] = b;
  end
endmodule
