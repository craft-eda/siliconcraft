// The `if` tests the whole vector, the event list names one bit of it: no reset.
module ff_async_member_wide (
    input  logic       clk,
    input  logic [1:0] rst,
    input  logic [3:0] d,
    output logic [3:0] q
);
  always_ff @(posedge clk or posedge rst[0]) begin
    if (rst) q <= 4'h0;
    else q <= d;
  end
endmodule
