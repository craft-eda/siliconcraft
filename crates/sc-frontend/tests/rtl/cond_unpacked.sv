// The conditional operator on unpacked arrays (IEEE 1800-2023 11.4.11): both arms have the
// same unpacked type and the result is that type, selected element by element. A nested array
// and an array of structs are selected the same way.
module cond_unpacked (
    input  logic       c,
    input  logic [7:0] a0,
    input  logic [7:0] a1,
    input  logic [7:0] b0,
    input  logic [7:0] b1,
    output logic [7:0] o0,
    output logic [7:0] o1,
    output logic [3:0] n00,
    output logic [3:0] n11,
    output logic       v
);
  typedef struct {
    logic [3:0] tag;
    logic       valid;
  } entry_t;

  logic [7:0] a [2];
  logic [7:0] b [2];
  logic [7:0] o [2];
  assign a[0] = a0;
  assign a[1] = a1;
  assign b[0] = b0;
  assign b[1] = b1;
  assign o = c ? a : b;
  assign o0 = o[0];
  assign o1 = o[1];

  logic [3:0] na [2][2];
  logic [3:0] nb [2][2];
  logic [3:0] no [2][2];
  assign na[0][0] = a0[3:0];
  assign na[0][1] = a0[7:4];
  assign na[1][0] = a1[3:0];
  assign na[1][1] = a1[7:4];
  assign nb[0][0] = b0[3:0];
  assign nb[0][1] = b0[7:4];
  assign nb[1][0] = b1[3:0];
  assign nb[1][1] = b1[7:4];
  assign no = c ? na : nb;
  assign n00 = no[0][0];
  assign n11 = no[1][1];

  entry_t ea [1];
  entry_t eb [1];
  entry_t eo [1];
  assign ea[0] = '{tag: a0[3:0], valid: a1[0]};
  assign eb[0] = '{tag: b0[3:0], valid: b1[0]};
  assign eo = c ? ea : eb;
  assign v = eo[0].valid;
endmodule
