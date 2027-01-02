// A plain `case` that writes different elements on its paths: each item is one write port, under
// the condition of its item.
module mem_case (
    input  logic       clk,
    input  logic [1:0] sel,
    input  logic [7:0] wdata,
    input  logic [1:0] raddr,
    output logic [7:0] rdata
);
  logic [7:0] mem [0:3];

  always_ff @(posedge clk) begin
    case (sel)
      2'd0: mem[0] <= wdata;
      2'd1: mem[1] <= wdata;
      2'd2: mem[2] <= ~wdata;
      default: ;
    endcase
  end

  assign rdata = mem[raddr];
endmodule
