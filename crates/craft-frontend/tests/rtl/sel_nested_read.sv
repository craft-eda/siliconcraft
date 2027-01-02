// A select above a select with a computed index, read: an element of a packed array picked by
// a computed index, then a bit, a part or an indexed part with a computed start. Descending and
// ascending ranges, three dimensions, a member, an unpacked array of packed arrays, a signed
// start and starts of 64 and 70 bits. An index outside its range reads x, which the Word IR
// carries as don't care.
module sel_nested_read (
    input  logic [3:0][7:0]   m,
    input  logic [0:3][0:7]   n,
    input  logic [2:0][4:0]   q,
    input  logic [1:0][3:0][7:0] t,
    input  logic signed [4:0] s,
    input  logic [1:0]        k,
    input  logic [2:0]        j,
    input  logic              b,
    input  logic [63:0]       s64,
    input  logic signed [63:0] ss64,
    input  logic [69:0]       s70,
    output logic [3:0]        up,
    output logic [3:0]        dn,
    output logic              bit_,
    output logic [3:0]        asc_up,
    output logic [3:0]        asc_dn,
    output logic              asc_bit,
    output logic [2:0]        rows3,
    output logic              odd_bit,
    output logic [1:0]        t3,
    output logic [2:0]        rng,
    output logic [1:0]        mem,
    output logic [1:0]        unp,
    output logic [3:0]        wide_u,
    output logic [3:0]        wide_s,
    output logic [3:0]        wide_70
);
  typedef struct packed {
    logic [3:0]      hi;
    logic [1:0][5:0] arr;
  } rec_t;
  rec_t r;
  logic [2:0][7:0] u [3];

  assign r = {m[3][3:0], n[1][0:3], m[1]};
  assign u[0] = m[2:0];
  assign u[1] = {m[3], m[1], m[0]};
  assign u[2] = {n[0], n[2], n[3]};

  assign up = m[k][s+:4];
  assign dn = m[k][s-:4];
  assign bit_ = m[k][j];
  assign asc_up = n[k][s+:4];
  assign asc_dn = n[k][s-:4];
  assign asc_bit = n[k][j];
  assign rows3 = q[k][s+:3];
  assign odd_bit = q[k][j];
  assign t3 = t[b][k][s+:2];
  assign rng = m[k][5:3];
  assign mem = r.arr[b][s+:2];
  assign unp = u[k][j][s+:2];
  assign wide_u = m[k][s64+:4];
  assign wide_s = m[k][ss64+:4];
  assign wide_70 = m[k][s70+:4];
endmodule
