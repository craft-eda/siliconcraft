// Blocking assignments to a block-local temporary and nonblocking assignments to registers in
// one block: the temporary is read at its new value, the registers at the value before the block.
module ff_mixed (
    input  logic       clk,
    input  logic [3:0] d,
    output logic [3:0] q,
    output logic [3:0] r
);
  always_ff @(posedge clk) begin
    logic [3:0] t;
    t = d + 4'd1;
    q <= t;
    r <= q;
  end
endmodule
