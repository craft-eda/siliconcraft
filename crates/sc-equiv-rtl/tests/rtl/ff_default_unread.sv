// A default setter over a member of a type the mapping does not read stays refused: an unpacked
// struct has no bit layout (IEEE 1800-2023 7.2, 10.9.2).
typedef struct {
  logic [3:0] x;
  logic       y;
} bad_t;
module ff_default_unread (
    input  logic clk,
    input  logic rst_n,
    input  logic d,
    output logic q
);
  bad_t r[2][2];
  always_ff @(posedge clk or negedge rst_n) begin
    if (!rst_n) begin
      for (int i = 0; i < 2; i++) r[i] <= '{default: 0};
    end else begin
      r[0][0].y <= d;
      r[1][0].y <= r[0][0].y;
    end
  end
  assign q = r[1][0].y;
endmodule
