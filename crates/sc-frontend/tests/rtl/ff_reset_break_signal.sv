// A `break` on a signal in a loop of the reset branch leaves the later elements unassigned on
// some paths: `RTL0262`.
module ff_reset_break_signal (
    input  logic       clk,
    input  logic       rst_n,
    input  logic       en,
    input  logic [3:0] d,
    output logic [3:0] o
);
  logic [3:0] m[3];
  always_ff @(posedge clk or negedge rst_n) begin
    if (!rst_n) begin
      for (int k = 0; k < 3; k++) begin
        if (en) break;
        m[k] <= 4'd0;
      end
    end else begin
      for (int k = 0; k < 3; k++) m[k] <= d;
    end
  end
  assign o = m[2];
endmodule
