// A member above a select with a computed index, read and written: an element of a packed array
// of packed structs picked by a computed index, then the member `f`, then a part with a computed
// start. Descending and ascending arrays. Each target starts from the old value. An index
// outside its range reads x and writes nothing (IEEE 1800-2023 11.5.1).
module sel_nested_member (
    input  logic [2:0][9:0]   ps_in,
    input  logic [0:2][9:0]   pa_in,
    input  logic [1:0]        k,
    input  logic signed [4:0] s,
    input  logic [5:0]        d6,
    input  logic [1:0]        d2,
    output logic [5:0]        rf,
    output logic [1:0]        rfu,
    output logic [1:0]        rfd,
    output logic [5:0]        raf,
    output logic [1:0]        rau,
    output logic [29:0]       wf,
    output logic [29:0]       wu,
    output logic [29:0]       wd,
    output logic [29:0]       waf,
    output logic [29:0]       wau
);
  typedef struct packed {
    logic [3:0] a;
    logic [5:0] f;
  } e_t;
  e_t [2:0] ps;
  e_t [0:2] pa;
  assign ps = ps_in;
  assign pa = pa_in;

  assign rf = ps[k].f;
  assign rfu = ps[k].f[s+:2];
  assign rfd = ps[k].f[s-:2];
  assign raf = pa[k].f;
  assign rau = pa[k].f[s+:2];

  e_t [2:0] w1, w2, w3;
  e_t [0:2] w4, w5;
  always_comb begin
    w1 = ps;
    w1[k].f = d6;
  end
  always_comb begin
    w2 = ps;
    w2[k].f[s+:2] = d2;
  end
  always_comb begin
    w3 = ps;
    w3[k].f[s-:2] = d2;
  end
  always_comb begin
    w4 = pa;
    w4[k].f = d6;
  end
  always_comb begin
    w5 = pa;
    w5[k].f[s+:2] = d2;
  end
  assign wf = w1;
  assign wu = w2;
  assign wd = w3;
  assign waf = w4;
  assign wau = w5;
endmodule
