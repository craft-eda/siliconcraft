// Unpacked arrays: a memory with a write and a read, an assignment pattern, an array of
// arrays and an array of structs.
module arrays (
    input  logic       clk,
    input  logic       we,
    input  logic [1:0] waddr,
    input  logic [1:0] raddr,
    input  logic [7:0] wdata,
    output logic [7:0] rdata,
    output logic [7:0] init_sel
);
  typedef struct {
    logic [3:0] tag;
    logic       valid;
  } entry_t;

  logic [7:0] mem [0:3];
  logic [7:0] rom [0:3] = '{8'd1, 8'd2, 8'd3, 8'd4};
  logic [3:0] grid [0:1][0:1];
  entry_t     ents [0:1];

  always_ff @(posedge clk) begin
    if (we) mem[waddr] <= wdata;
    grid[0][0] <= wdata[3:0];
    grid[1][1] <= wdata[7:4];
    ents[0] <= '{tag: wdata[3:0], valid: we};
  end

  assign rdata = mem[raddr];
  assign init_sel = rom[raddr] ^ {grid[1][1], grid[0][0]} ^ {3'd0, ents[0].valid, ents[0].tag};
endmodule
