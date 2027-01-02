// A word written by byte lanes in a loop: each lane is a write port with a mask of 8 bits.
module mem_byte_loop (
    input  logic        clk,
    input  logic        we,
    input  logic [3:0]  be,
    input  logic [1:0]  waddr,
    input  logic [1:0]  raddr,
    input  logic [31:0] wdata,
    output logic [31:0] rdata
);
  logic [31:0] mem [0:3];

  always_ff @(posedge clk) begin
    if (we) begin
      for (int i = 0; i < 4; i++) begin
        if (be[i]) mem[waddr][8*i +: 8] <= wdata[8*i +: 8];
      end
    end
  end

  assign rdata = mem[raddr];
endmodule
