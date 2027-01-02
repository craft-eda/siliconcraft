// The default setter over a nested packed struct with a packed array and a vector
// member (IEEE 1800-2023 10.9.2).
typedef struct packed {
  logic [1:0] lo;
  logic [1:0] kind;
} inner_t;
typedef struct packed {
  logic            v;
  inner_t          in;
  logic [1:0][2:0] arr;
} outer_t;
module ff_default_nested (
    input  logic        clk,
    input  logic        rst_n,
    input  logic [10:0] d,
    output logic [10:0] q
);
  outer_t r[2];
  always_ff @(posedge clk or negedge rst_n) begin
    if (!rst_n) begin
      for (int i = 0; i < 2; i++) r[i] <= '{default: 0};
    end else begin
      r[0] <= d;
      r[1] <= r[0];
    end
  end
  assign q = r[1];
endmodule
