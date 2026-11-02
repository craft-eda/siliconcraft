// An if on an x condition: y is x where the two branches differ.
module run_ifx (input logic a, b, output logic y);
  logic c;
  assign c = 1'bx;
  always_comb begin
    if (c) y = a; else y = b;
  end
endmodule
