// `?:` over unpacked aggregates with a condition that may be x (IEEE 1800-2023 11.4.11, p. 286):
// equal operands give the operand; otherwise a struct of four-state members without initial
// values gives x (Table 7-1), and an array combines element by element, down to elements that
// are no arrays, an element that does not match (every bit the same, x matching x) giving x.
// A struct with a two-state member or a member initial value is mapped under a condition that
// is never x (here a top input).
module comb_cond_unpacked (
    input  logic       c,
    input  logic       d,
    input  logic [3:0] a0,
    input  logic [3:0] a1,
    input  logic [3:0] b0,
    input  logic [3:0] b1,
    input  bit   [3:0] e0,
    input  bit   [3:0] e1,
    input  bit   [3:0] f0,
    input  bit   [3:0] f1,
    output logic [7:0] ys,
    output logic [7:0] ya,
    output bit   [7:0] yt,
    output logic [7:0] yi,
    output logic [15:0] ym,
    output logic [15:0] yo2,
    output logic [7:0] yw
);
  typedef struct {
    logic [3:0] p;
    logic [3:0] q;
  } s_t;
  typedef struct {
    bit [3:0] p;
    bit [3:0] q;
  } t_t;
  // A member with an initial value: its default is that value (7.2.2, Table 7-1).
  typedef struct {
    logic [3:0] p = 4'h5;
    logic [3:0] q;
  } i_t;
  // A member that is an array of structs takes the defaults of its elements (Table 7-1).
  typedef struct {
    i_t arr [2];
    logic [3:0] r;
  } w_t;
  w_t wv;
  assign yw = {wv.arr[1].p, wv.arr[0].q};
  s_t sa, sb, so;
  i_t ia, ib, io;
  // An array of arrays is combined down to its leaf elements; an array of structs by struct.
  logic [3:0] ma [2][2];
  logic [3:0] mb [2][2];
  logic [3:0] mo [2][2];
  s_t sa2 [2];
  s_t sb2 [2];
  s_t so2 [2];
  t_t ta, tb, to;
  logic [3:0] aa [2];
  logic [3:0] ab [2];
  logic [3:0] ao [2];
  always_comb begin
    sa.p = a0;
    sa.q = a1;
    sb.p = b0;
    sb.q = b1;
    ta.p = e0;
    ta.q = e1;
    tb.p = f0;
    tb.q = f1;
    aa[0] = a0;
    aa[1] = a1;
    ab[0] = b0;
    ab[1] = b1;
    ia.p = a0;
    ia.q = a1;
    ib.p = b0;
    ib.q = b1;
    ma[0][0] = a0;
    ma[0][1] = a1;
    ma[1][0] = a1;
    ma[1][1] = a1;
    mb[0][0] = b0;
    mb[0][1] = b1;
    mb[1][0] = b1;
    mb[1][1] = b1;
    sa2[0].p = a0;
    sa2[0].q = a1;
    sa2[1].p = a1;
    sa2[1].q = a1;
    sb2[0].p = b0;
    sb2[0].q = b1;
    sb2[1].p = b1;
    sb2[1].q = b1;
  end
  // The top inputs are defined; `c / d` is x for d = 0 (11.4.3), else c.
  logic k;
  assign k = c / d;
  assign so = k ? sa : sb;
  assign to = c ? ta : tb;
  assign ao = k ? aa : ab;
  assign ys = {so.q, so.p};
  assign yt = {to.q, to.p};
  assign ya = {ao[1], ao[0]};
  assign io = c ? ia : ib;
  assign mo = k ? ma : mb;
  assign so2 = k ? sa2 : sb2;
  assign yi = {io.q, io.p};
  assign ym = {mo[1][1], mo[1][0], mo[0][1], mo[0][0]};
  assign yo2 = {so2[1].q, so2[1].p, so2[0].q, so2[0].p};
endmodule
