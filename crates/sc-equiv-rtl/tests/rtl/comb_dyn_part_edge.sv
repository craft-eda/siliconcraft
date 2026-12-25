// A part whose computed base puts it partly or wholly outside its member or element
// (IEEE 1800-2023 11.5.1).
module comb_dyn_part_edge (
    input  logic [1:0]  l,
    input  logic [2:0]  o,
    input  logic [4:0]  d,
    output logic [35:0] y,
    output logic [15:0] low
);
  typedef struct packed {
    logic [7:0] w;
    logic [3:0] be;
  } ent_t;
  ent_t [2:0] q;
  logic [1:0][7:0] b;
  always_comb begin
    q = '0;
    q[l].w[2 * o +: 4] = d[3:0];
    q[l].be[o] = d[4];
    b = '0;
    b[l[0]][o -: 5] = d;
  end
  assign y = q;
  assign low = b;
endmodule
