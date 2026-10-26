// Concatenation and replication, nested and with constants.
module concat_repl (
    input  logic [3:0]  a,
    input  logic [3:0]  b,
    input  logic        c,
    output logic [7:0]  cat2,
    output logic [8:0]  cat3,
    output logic [15:0] repl,
    output logic [11:0] mixed,
    output logic [7:0]  nested
);
  assign cat2 = {a, b};
  assign cat3 = {c, a, b};
  assign repl = {4{a}};
  assign mixed = {{2{c, a}}, 2'b01};
  assign nested = {{2{c}}, {a[1:0], b[3:0]}};
endmodule
