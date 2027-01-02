// The `if` tests another member of the struct than the one of the event list: no reset.
module ff_async_member_two (
    input logic clk,
    input struct packed {
      logic rst_n;
      logic arm_n;
    } hw,
    input logic [3:0] d,
    output logic [3:0] q
);
  always_ff @(posedge clk or negedge hw.rst_n) begin
    if (!hw.arm_n) q <= 4'h0;
    else q <= d;
  end
endmodule
