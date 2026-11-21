// A 4-bit register on an enable and a 1-bit register on that enable and a second signal: the
// small group joins the gate of the wide one.
module cg_join (
    input  logic       clk,
    input  logic       en,
    input  logic       f,
    input  logic [3:0] d,
    input  logic       e,
    output logic [3:0] q,
    output logic       r
);
  always_ff @(posedge clk) begin
    if (en) q <= d;
    if (en && f) r <= e;
  end
endmodule
