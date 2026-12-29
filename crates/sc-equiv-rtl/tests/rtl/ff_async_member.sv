// A reset edge on a constant member or bit of a variable (IEEE 1800-2023 9.4.2: an edge of
// an expression of one bit): a member of a packed struct port, a bit of a vector, members of an
// unpacked struct, and one bit under two names of a packed union.
package ff_async_member_pkg;
  typedef struct packed {
    logic       rst;
    logic [3:0] d;
    logic       rst_n;
  } hw_t;
  typedef struct {
    logic       rst_n;
    logic [3:0] d;
  } ctl_t;
  typedef union packed {
    hw_t        s;
    logic [5:0] raw;
  } view_t;
endpackage

module ff_async_member (
    input  logic                     clk,
    input  ff_async_member_pkg::hw_t hw,
    input  logic [2:1]               rsts,
    output logic [3:0]               a_o,
    output logic [3:0]               b_o,
    output logic [3:0]               c_o,
    output logic [3:0]               e_o,
    output logic [3:0]               f_o
);
  ff_async_member_pkg::ctl_t  ctl;
  ff_async_member_pkg::view_t view;
  assign ctl.rst_n = rsts[1];
  assign ctl.d     = ~hw.d;
  assign view.raw  = hw;

  always_ff @(posedge clk or negedge hw.rst_n) begin
    if (~hw.rst_n) a_o <= 4'h1;
    else a_o <= hw.d;
  end

  always_ff @(posedge clk or posedge rsts[2]) begin
    if (rsts[2]) b_o <= 4'h2;
    else b_o <= hw.d;
  end

  always_ff @(posedge clk or negedge ctl.rst_n) begin
    if (ctl.rst_n == 0) c_o <= 4'h3;
    else c_o <= ctl.d;
  end

  always_ff @(posedge clk or posedge hw.rst) begin
    if (hw.rst) e_o <= 4'h4;
    else e_o <= hw.d;
  end

  always_ff @(posedge clk or negedge view.s.rst_n) begin
    if (!view.raw[0]) f_o <= 4'h5;
    else f_o <= view.s.d;
  end
endmodule
