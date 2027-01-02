// A call that reads and writes a register of a clocked block of blocking assignments.
module subprog_effect_ff (
    input  logic       clk,
    input  logic       rst,
    input  logic       en,
    output logic [2:0] q
);
  function void step();
    q = q + 3'd1;
    q = q + 3'd1;
  endfunction
  always @(posedge clk) begin
    if (rst) q = 3'd0;
    else if (en) step();
  end
endmodule
