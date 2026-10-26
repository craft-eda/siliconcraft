// The value of an increment or of an assignment used inside an expression has no form in the
// exchange.
module increment_value (
    input  logic [3:0] a,
    output logic [3:0] y,
    output logic [3:0] z
);
  always_comb begin
    automatic logic [3:0] x = a;
    automatic logic [3:0] w = a;
    y = x++;
    z = (w = a) + 4'd1;
  end
endmodule
