// Six rows and a 3-bit index: the addresses 6 and 7 are outside. A two-state element reads 0
// there (a guard after the read), a four-state element reads the free value of the read port.
module mem_ranges (
    input  logic       clk,
    input  logic       we,
    input  logic [2:0] wa,
    input  logic [2:0] ra,
    input  logic [7:0] wd,
    output bit   [7:0] rd2,
    output logic [7:0] rd4
);
  bit   [7:0] m2 [0:5];
  logic [7:0] m4 [0:5];

  always_ff @(posedge clk) begin
    if (we) begin
      m2[wa] <= wd;
      m4[wa] <= wd;
    end
  end

  assign rd2 = m2[ra];
  assign rd4 = m4[ra];
endmodule
