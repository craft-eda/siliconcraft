// An indexed part with a computed base of a member or an element that computed indices choose, and
// the elements of a concatenation that computed indices place (IEEE 1800-2023 7.4.5, 11.4.12, 11.5.1).
module comb_dyn_part (
    input  logic [2:0]  p,
    input  logic [1:0]  l,
    input  logic [2:0]  o,
    input  logic [7:0]  d,
    input  logic [95:0] init,
    output logic [95:0] y,
    output logic [47:0] up,
    output logic [47:0] down,
    output logic [31:0] cat,
    output logic [19:0] both
);
  typedef struct packed {
    logic [7:0] w;
    logic [3:0] be;
  } ent_t;
  ent_t [1:0][3:0] q;
  logic [3:0][0:11] a;
  logic [3:0][11:0] b;
  logic [3:0][5:0] ecc;
  logic [3:0][1:0] dat;
  struct packed {
    logic [1:0] hi;
    logic [1:0] lo;
  } [3:0] m;
  logic [3:0] k;

  always_comb begin
    q = init;
    q[p[0]][l].w[o[1:0] +: 4] = d[3:0];
    q[p[1]][l].be[o[1:0]] = d[4];
  end
  assign y = q;

  always_comb begin
    a = init[47:0];
    a[l][o +: 5] = d[4:0];
    b = init[47:0];
    b[l][4'(o) + 4'd4 -: 5] = d[4:0];
  end
  assign up = a;
  assign down = b;

  // Each operand of the concatenation takes its bits of the value; the first one the highest.
  always_comb begin
    ecc = init[23:0];
    dat = init[31:24];
    {ecc[l], dat[p[1:0]]} = d;
  end
  assign cat = {ecc, dat};

  // Two members that computed indices place and that cannot be the same bits, one of them in a
  // nested concatenation with a part at a constant place.
  always_comb begin
    m = init[15:0];
    {m[p[1:0]].hi, {m[o[1:0]].lo, k}} = d;
  end
  assign both = {m, k};
endmodule
