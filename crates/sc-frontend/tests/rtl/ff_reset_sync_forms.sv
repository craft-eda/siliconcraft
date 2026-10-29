// The same reset branches with a synchronous reset: no separate branch, the whole body is logic
// in front of the register, so a value that depends on a signal and a variable assigned on some
// paths are fine (IEEE 1800-2023 9.2.2.4, page 223: one event control). The active-high
// asynchronous form follows with a loop and an `if` on a parameter.
module ff_reset_sync_forms #(
    parameter bit P = 1'b1
) (
    input  logic        clk,
    input  logic        rst_n,
    input  logic        rst,
    input  logic        mode,
    input  logic        en,
    input  logic [7:0]  d,
    output logic [7:0]  s_q,
    output logic [7:0]  h_q,
    output logic [15:0] arr_o,
    output logic [7:0]  a_q,
    output logic [15:0] aarr_o
);
  logic [7:0] arr[2];
  logic [7:0] aarr[2];

  always_ff @(posedge clk) begin
    if (!rst_n) begin
      if (mode) s_q <= 8'h11;
      else s_q <= 8'h22;
      if (en) h_q <= 8'h00;
      for (int i = 0; i < 2; i++) arr[i] <= 8'(i + 5);
    end else begin
      s_q <= d;
      h_q <= d;
      for (int i = 0; i < 2; i++) arr[i] <= d + 8'(i);
    end
  end

  assign arr_o = {arr[1], arr[0]};

  always_ff @(posedge clk or posedge rst) begin
    if (rst) begin
      if (P) a_q <= 8'ha5;
      for (int i = 0; i < 2; i++) aarr[i] <= 8'(i + 9);
    end else begin
      a_q <= d;
      for (int i = 0; i < 2; i++) aarr[i] <= d + 8'(i);
    end
  end

  assign aarr_o = {aarr[1], aarr[0]};
endmodule
