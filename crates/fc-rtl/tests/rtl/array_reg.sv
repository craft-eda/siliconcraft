// A register file: an array of registers with a reset loop (foreach), a write through a computed
// index and a read through a computed index.
module array_reg (
    input  logic       clk,
    input  logic       rst_n,
    input  logic       we,
    input  logic [1:0] wa,
    input  logic [1:0] ra,
    input  logic [7:0] wd,
    output logic [7:0] rd
);
  logic [7:0] rf[4];
  always_ff @(posedge clk or negedge rst_n) begin
    if (!rst_n) begin
      foreach (rf[i]) rf[i] <= 8'h00;
    end else if (we) begin
      rf[wa] <= wd;
    end
  end
  assign rd = rf[ra];
endmodule
