// An operand of a dynamically sized type is refused.
module stream_dyn_queue (
    input logic [7:0] a,
    output logic [7:0] y
);
  logic [7:0] q[$];
  always_comb begin
    y = {<<{q}};
  end
endmodule
