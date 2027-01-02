// Two items of a `unique case` that can match together: the result is x where they do. The
// writes of `mem` (one item writes it, the other only a register) and of `mem2` (both items
// write it) and the register follow the same rule.
module mem_unique (
    input  logic       clk,
    input  logic       a,
    input  logic       b,
    input  logic [7:0] d,
    input  logic [1:0] raddr,
    output logic [7:0] rdata,
    output logic [7:0] rdata2,
    output logic [7:0] r
);
  logic [7:0] mem [0:3];
  logic [7:0] mem2 [0:3];

  always_ff @(posedge clk) begin
    unique case (1'b1)
      a: begin mem[0] <= d; mem2[0] <= d; r <= d; end
      b: begin mem2[1] <= d; r <= ~d; end
      default: ;
    endcase
  end

  assign rdata = mem[raddr];
  assign rdata2 = mem2[raddr];
endmodule
