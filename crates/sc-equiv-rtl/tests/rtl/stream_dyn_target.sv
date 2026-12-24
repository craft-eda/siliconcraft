// An operand of a streaming target that a run-time index places is refused.
module stream_dyn_target (
    input logic [3:0] a,
    input logic i,
    output logic [7:0] y
);
  always_comb begin
    y = '0;
    {<<{y[4*i+:4]}} = a;
  end
endmodule
