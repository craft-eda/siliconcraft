// A plain `case` with two write arms (two ports on one array) and a default that holds.
module array_reg_case (
    input  logic       clk,
    input  logic [1:0] sel,
    input  logic [1:0] addr_a,
    input  logic [1:0] addr_b,
    input  logic [1:0] raddr,
    input  logic [7:0] data_a,
    input  logic [7:0] data_b,
    output logic [7:0] rdata
);
  logic [7:0] mem [0:3];

  always_ff @(posedge clk) begin
    case (sel)
      2'd1:    mem[addr_a] <= data_a;
      2'd2:    mem[addr_b] <= data_b;
      default: ;
    endcase
  end

  assign rdata = mem[raddr];
endmodule
