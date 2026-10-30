// Help example of `synth.remove_unread`: `spare` is a register that nothing reads, so its four
// bits are removed; `q_r` drives the output and stays.
module unread_reg (
    input  logic       clk,
    input  logic [3:0] d,
    output logic [3:0] q
);
  logic [3:0] q_r;
  logic [3:0] spare;
  always_ff @(posedge clk) begin
    q_r   <= d;
    spare <= q_r ^ d;
  end
  assign q = q_r;
endmodule
