// Bitwise, reduction and logical operators.
module ops_logic (
    input  logic [3:0] a,
    input  logic [3:0] b,
    output logic [3:0] and_o,
    output logic [3:0] or_o,
    output logic [3:0] xor_o,
    output logic [3:0] xnor_o,
    output logic [3:0] not_o,
    output logic       red_and,
    output logic       red_or,
    output logic       red_xor,
    output logic       red_nand,
    output logic       red_nor,
    output logic       red_xnor,
    output logic       land,
    output logic       lor,
    output logic       lnot,
    output logic       limp,
    output logic       leqv,
    output logic [2:0] cnt,
    output logic       onehot,
    output logic       onehot0
);
  assign and_o = a & b;
  assign or_o = a | b;
  assign xor_o = a ^ b;
  assign xnor_o = a ~^ b;
  assign not_o = ~a;
  assign red_and = &a;
  assign red_or = |a;
  assign red_xor = ^a;
  assign red_nand = ~&a;
  assign red_nor = ~|a;
  assign red_xnor = ~^a;
  assign land = (|a) && (|b);
  assign lor = (|a) || (|b);
  assign lnot = !(|a);
  assign limp = (|a) -> (|b);
  assign leqv = (|a) <-> (|b);
  assign cnt = $countones(a);
  assign onehot = $onehot(a);
  assign onehot0 = $onehot0(b);
endmodule
