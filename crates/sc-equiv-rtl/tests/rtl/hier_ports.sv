// Port ranges and names (IEEE 1800-2023 23.2.2, 7.4.1): descending, ascending, offset, packed 2D and
// packed struct ports.
typedef struct packed {
  logic [3:0] a;
  logic [1:0] b;
} hier_ports_st;

module hier_ports (
  input logic [3:0] d,
  input logic [0:3] asc,
  input logic [7:4] off,
  input logic [1:0][3:0] p2,
  input hier_ports_st s,
  input logic one,
  output logic [3:0] od,
  output logic [0:3] oasc,
  output logic [7:4] ooff,
  output logic [1:0][3:0] op2,
  output hier_ports_st os,
  output logic oone
);
  assign od = d;
  assign oasc = asc;
  assign ooff = off;
  assign op2 = p2;
  assign os = s;
  assign oone = one;
endmodule
