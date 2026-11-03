// Bits that a combinational procedure does not assign on every path keep their old value
// (IEEE 1800-2023 9.2.2.2), but only a read sees it. `mask` is read only after it is written
// (csr_regfile of CVA6), the static block variable `t` too, and `ft_n` only in a branch that
// the parameter makes dead (cva6_fifo_v3): none is a latch. `held` is read by a continuous
// assignment and is a latch; `part` is read by the procedure itself after a write on some
// paths only and is a latch too.
module latch_unread #(
    parameter bit Alt = 1'b0
) (
    input  logic       clk,
    input  logic [1:0] op,
    input  logic       en,
    input  logic [3:0] a,
    input  logic [3:0] b,
    output logic [3:0] y,
    output logic [3:0] w,
    output logic [3:0] q,
    output logic [3:0] r
);
  logic [3:0] mask;
  logic [3:0] ft_n;
  logic [3:0] ft_q;
  logic [3:0] held;
  logic [3:0] part;

  always_comb begin
    y = a;
    w = b;
    case (op)
      2'd0: begin
        mask = a ^ b;
        y = b & mask;
      end
      2'd1: begin : blk
        logic t;
        t = a[0];
        if (t) w = a;
      end
      default: ;
    endcase
    if (en) ft_n = a;
    if (en) held = b;
    if (op[1]) part = a;
    r = part;
  end

  always_ff @(posedge clk) if (Alt) ft_q <= ft_n;

  assign q = held;
endmodule
