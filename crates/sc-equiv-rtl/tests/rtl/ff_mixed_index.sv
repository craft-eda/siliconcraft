// A blocking temporary used as the index of a nonblocking write sees its new value.
module ff_mixed_index (
    input  logic       clk,
    input  logic [1:0] ptr,
    input  logic [3:0] d,
    output logic [15:0] mem
);
  always_ff @(posedge clk) begin
    logic [1:0] idx;
    idx = ptr + 2'd1;
    mem[idx*4+:4] <= d;
  end
endmodule
