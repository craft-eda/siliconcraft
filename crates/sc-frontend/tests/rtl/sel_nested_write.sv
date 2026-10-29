// A select above a select with a computed index, written: an element of a packed array picked
// by a computed index, then a bit, a part or an indexed part with a computed start. Each target
// starts from the old value, so a bit that is not written keeps it. An index outside its range
// writes nothing, and a window that sticks out of its element is clipped there.
module sel_nested_write (
    input  logic [3:0][7:0]   m,
    input  logic [0:3][0:7]   n,
    input  logic [2:0][4:0]   q,
    input  logic [1:0][3:0][7:0] t,
    input  logic signed [4:0] s,
    input  logic [1:0]        k,
    input  logic [2:0]        j,
    input  logic              b,
    input  logic [3:0]        d4,
    input  logic [2:0]        d3,
    input  logic [1:0]        d2,
    input  logic              d1,
    input  logic [63:0]       s64,
    input  logic signed [63:0] ss64,
    input  logic [69:0]       s70,
    output logic [3:0][7:0]   up,
    output logic [3:0][7:0]   dn,
    output logic [3:0][7:0]   bit_,
    output logic [0:3][0:7]   asc_up,
    output logic [0:3][0:7]   asc_dn,
    output logic [0:3][0:7]   asc_bit,
    output logic [2:0][4:0]   rows3,
    output logic [2:0][4:0]   odd_bit,
    output logic [1:0][3:0][7:0] t3,
    output logic [3:0][7:0]   rng,
    output logic [15:0]       mem,
    output logic [2:0][7:0]   unp [3],
    output logic [3:0][7:0]   wide_u,
    output logic [3:0][7:0]   wide_s,
    output logic [3:0][7:0]   wide_70
);
  typedef struct packed {
    logic [3:0]      hi;
    logic [1:0][5:0] arr;
  } rec_t;
  rec_t r;

  always_comb begin
    up = m;
    up[k][s+:4] = d4;
  end
  always_comb begin
    dn = m;
    dn[k][s-:4] = d4;
  end
  always_comb begin
    bit_ = m;
    bit_[k][j] = d1;
  end
  always_comb begin
    asc_up = n;
    asc_up[k][s+:4] = d4;
  end
  always_comb begin
    asc_dn = n;
    asc_dn[k][s-:4] = d4;
  end
  always_comb begin
    asc_bit = n;
    asc_bit[k][j] = d1;
  end
  always_comb begin
    rows3 = q;
    rows3[k][s+:3] = d3;
  end
  always_comb begin
    odd_bit = q;
    odd_bit[k][j] = d1;
  end
  always_comb begin
    t3 = t;
    t3[b][k][s+:2] = d2;
  end
  always_comb begin
    rng = m;
    rng[k][5:3] = d3;
  end
  always_comb begin
    r = {m[3][3:0], n[1][0:3], m[1]};
    r.arr[b][s+:2] = d2;
    mem = r;
  end
  always_comb begin
    for (int x = 0; x < 3; x++) unp[x] = {n[x], m[x], 8'(q[x])};
    unp[k][j][s+:2] = d2;
  end
  always_comb begin
    wide_u = m;
    wide_u[k][s64+:4] = d4;
  end
  always_comb begin
    wide_s = m;
    wide_s[k][ss64+:4] = d4;
  end
  always_comb begin
    wide_70 = m;
    wide_70[k][s70+:4] = d4;
  end
endmodule
