// `$clog2` whose argument is computed from parameters only: members of a struct parameter and
// calls of `$clog2` inside a larger expression (IEEE 1800-2023 6.20, 20.8.1).
package expr_clog2_const_pkg;
  typedef struct packed {
    int unsigned block;
    int unsigned len;
  } cfg_t;
  typedef struct {
    int unsigned block;
    int unsigned len;
  } ucfg_t;
endpackage

module expr_clog2_const_sub
  import expr_clog2_const_pkg::*;
#(
    parameter cfg_t Cfg = '0,
    parameter int N = 5
) (
    input  logic [7:0] a,
    output logic [7:0] y0,
    output logic [7:0] y1,
    output logic [7:0] y2,
    output logic [7:0] y3,
    output logic [7:0] y4,
    output logic [7:0] y5
);
  localparam ucfg_t U = '{block: 520, len: 1};
  always_comb begin
    // slang evaluates the call on the right side of an assignment, and not in a condition.
    y0 = 8'(a[3:0] > $clog2(Cfg.block / 32'd8));
    y1 = a + 8'($clog2(Cfg.len + N));
    y2 = 8'(a[3:0] > $clog2(U.block / 32'd8));
    y3 = 8'(a[3:0] > $clog2(Cfg.len / 32'd100));
    y4 = '0;
    if (a[3:0] > 2 ** $clog2(Cfg.len / N)) y4 = 8'd1;
    y5 = '0;
    if (a == (2 ** $clog2(((Cfg.block / N) / 2) / 1)) - 1) y5 = 8'd1;
  end
endmodule

module expr_clog2_const (
    input  logic [7:0] a,
    output logic [7:0] y0,
    output logic [7:0] y1,
    output logic [7:0] y2,
    output logic [7:0] y3,
    output logic [7:0] y4,
    output logic [7:0] y5
);
  expr_clog2_const_sub #(
      .Cfg('{block: 64, len: 27})
  ) u (.*);
endmodule
