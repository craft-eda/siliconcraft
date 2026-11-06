// The facts the mapping reads for the search: an enum register of a package type in a module
// with two instances after the registers of the top (and after a register of its own), a
// member of enum type of a packed struct split over two registers, a unique case on a register
// without default, a unique case on 1'b1 with an inverted label, a unique0 case on an input bit
// and a register bit (the input bit is left out), a unique case under a branch (no fact) and
// a priority case on an input (no register bit).
package hier_facts_pkg;
  typedef enum logic [1:0] {L0, L1, L2} leaf_e;
endpackage

module hier_facts_leaf import hier_facts_pkg::*; (
  input  logic       clk,
  input  logic       rst,
  input  logic [1:0] a,
  output logic       y
);
  logic  t;
  leaf_e s;
  always_ff @(posedge clk) t <= a[0];
  always_ff @(posedge clk or posedge rst)
    if (rst) s <= L0;
    else s <= leaf_e'(a);
  assign y = ^s ^ t;
endmodule

module hier_facts (
  input  logic       clk,
  input  logic       rst,
  input  logic [1:0] a,
  input  logic [2:0] sel_i,
  input  logic       go,
  output logic [3:0] y
);
  typedef enum logic [2:0] {HAVE = 3'b001, RUN = 3'b010, HALT = 3'b100} dbg_e;
  typedef struct packed {
    logic [1:0] pad;
    dbg_e       st;
  } pack_t;
  logic [3:0] other_q;
  pack_t      p_q;
  logic       e0_q, e1_q, e2_q;
  logic       y0, y1;
  logic [3:0] r;
  always_ff @(posedge clk or posedge rst)
    if (rst) begin
      other_q <= 4'd0;
      p_q.pad <= 2'b00;
      p_q.st[2:1] <= 2'b00;
      e0_q    <= 1'b1;
      e1_q    <= 1'b1;
      e2_q    <= 1'b0;
    end else begin
      other_q <= other_q + 4'd1;
      p_q.st[2:1] <= sel_i[2:1];
      e0_q    <= sel_i[0];
      e1_q    <= ~sel_i[1];
      e2_q    <= sel_i[2];
    end
  // Bit 0 of the enum member in a block of its own: the member spans two register runs.
  always_ff @(posedge clk or posedge rst)
    if (rst) p_q.st[0] <= 1'b1;
    else p_q.st[0] <= sel_i[0];
  always_comb begin
    r = 4'd0;
    unique case (p_q.st)
      HAVE: r = 4'd1;
      RUN:  r = 4'd2;
    endcase
    unique case (1'b1)
      e0_q:  r[3] = 1'b1;
      ~e1_q: r[2] = 1'b1;
      e2_q:  r[1] = 1'b1;
    endcase
    if (go) begin
      unique case (other_q[1:0])
        2'd0: r[0] = 1'b1;
        2'd1: r[0] = 1'b0;
      endcase
    end
    unique0 case ({sel_i[0], e2_q})
      2'b01: r[2] = 1'b0;
      2'b11: r[2] = 1'b1;
    endcase
    priority case (sel_i)
      3'd0: r[1] = 1'b0;
      3'd1: r[1] = 1'b1;
    endcase
  end
  hier_facts_leaf u0 (.clk(clk), .rst(rst), .a(a), .y(y0));
  hier_facts_leaf u1 (.clk(clk), .rst(rst), .a(~a), .y(y1));
  assign y = r ^ {2'b00, y0, y1} ^ other_q ^ {1'b0, p_q.st};
endmodule
