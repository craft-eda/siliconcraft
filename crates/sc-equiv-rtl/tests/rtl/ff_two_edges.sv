// Three edges in the event list, none of them a reset in the first statement: not a flip-flop.
module ff_two_edges (
    input  logic       clk,
    input  logic       rst_n,
    input  logic [3:0] d,
    output logic [3:0] q
);
  always_ff @(posedge clk or negedge clk or negedge rst_n) begin
    if (!rst_n) q <= 4'h0;
    else q <= d;
  end
endmodule
