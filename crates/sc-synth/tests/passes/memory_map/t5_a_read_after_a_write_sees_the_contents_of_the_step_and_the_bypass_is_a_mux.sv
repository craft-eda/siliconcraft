// Source of the ops in the .sw file of the same name: a read after a write sees the contents of
// the present step, and the bypass of a write to the read address is a multiplexer. Cut down to
// 4 rows of 2 bits.
module t5 (
  input  logic       clk, we,
  input  logic [1:0] wa, ra, wd,
  output logic [1:0] qb
);
  logic [1:0] mem_q [0:3];
  logic [1:0] mem_d [0:3];
  always_comb begin
    mem_d = mem_q;
    if (we) mem_d[wa] = wd;
  end
  always_ff @(posedge clk) mem_q <= mem_d;
  assign qb = (we && wa == ra) ? wd : mem_q[ra];
endmodule
