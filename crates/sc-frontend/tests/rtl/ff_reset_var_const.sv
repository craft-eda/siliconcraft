// The reset value of a register is a variable that continuous assignments drive with constants:
// one assignment, a chain of assignments, a field of a struct array (a register file with
// special reset values), and the same value behind a synchronous reset.
module ff_reset_var_const (
    input  logic        clk,
    input  logic        rst_n,
    input  logic [3:0]  d,
    output logic [3:0]  one_q,
    output logic [3:0]  chain_q,
    output logic [3:0]  sync_q,
    output logic [3:0]  field_q [2]
);
  logic [3:0] one;
  assign one = 4'h5;

  logic [3:0] a, b, c;
  assign c = b;
  assign b = a;
  assign a = 4'h9;

  typedef struct packed {
    logic [3:0] lo;
    logic [3:0] hi;
  } region_t;
  region_t [1:0] regions;
  assign regions = '{'{lo: 4'h1, hi: 4'h2}, '{lo: 4'h3, hi: 4'h4}};

  always_ff @(posedge clk or negedge rst_n) begin
    if (!rst_n) one_q <= one;
    else one_q <= d;
  end

  always_ff @(posedge clk or negedge rst_n) begin
    if (!rst_n) chain_q <= c;
    else chain_q <= d;
  end

  always_ff @(posedge clk) begin
    if (!rst_n) sync_q <= c;
    else sync_q <= d;
  end

  for (genvar i = 0; i < 2; i++) begin : g_field
    always_ff @(posedge clk or negedge rst_n) begin
      if (!rst_n) field_q[i] <= regions[i].hi;
      else field_q[i] <= d;
    end
  end
endmodule
