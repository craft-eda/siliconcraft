// Registers written with blocking assignments (IEEE 1800-2023 10.4.1): a read before the write sees
// the value of the register, a read after it the new one, also when only some paths write it.
module ff_blocking_state (
  input  logic       clk,
  input  logic       rst_n,
  input  logic       en,
  input  logic       flip,
  input  logic [3:0] d,
  output logic       tgl,
  output logic       slow,
  output logic [3:0] cnt,
  output logic [3:0] seen
);
  always_ff @(posedge clk, negedge rst_n) begin
    if (~rst_n) begin
      tgl = 1'b1;
      slow <= 1'b0;
    end else begin
      if (en) begin
        if (flip) tgl = !tgl;
        slow <= !slow;
      end else begin
        tgl = 1'b1;
        slow <= tgl;
      end
    end
  end

  always_ff @(posedge clk) begin
    if (!rst_n) cnt = 4'd0;
    if (en) cnt = cnt + d;
    if (flip) cnt[1:0] = 2'b10;
    seen = cnt ^ {3'b000, en};
  end
endmodule
