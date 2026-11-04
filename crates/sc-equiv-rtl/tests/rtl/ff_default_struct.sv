// The default setter over an unpacked array of packed structs in a reset loop (IEEE 1800-2023
// 10.9.2): every member of every element takes the default. The element type is a type
// parameter, as in a branch target buffer.
module ff_default_struct #(
    parameter type pred_t = struct packed {
      logic       valid;
      logic [3:0] target;
    }
) (
    input  logic        clk,
    input  logic        rst_n,
    input  logic [9:0]  d,
    output logic [9:0]  q
);
  pred_t r[2][2];
  always_ff @(posedge clk or negedge rst_n) begin
    if (!rst_n) begin
      for (int i = 0; i < 2; i++) r[i] <= '{default: 0};
    end else begin
      r[0][0] <= d[4:0];
      r[0][1] <= d[9:5];
      r[1][0] <= r[0][0];
      r[1][1] <= r[0][1];
    end
  end
  assign q = {r[1][1], r[1][0]};
endmodule
