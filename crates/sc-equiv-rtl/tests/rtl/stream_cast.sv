// Casts of a streaming concatenation (IEEE 1800-2023 6.24.3, 11.4.14) and their use in
// expressions: the sign of the result is the sign of the cast type.
module stream_cast (
    input logic [7:0] a,
    input logic [7:0] b,
    output logic [7:0] y_not,
    output logic [15:0] y_sext,
    output logic [15:0] y_zext,
    output logic y_lt,
    output logic y_ltu,
    output logic [7:0] y_xor,
    output logic [15:0] y_cat
);
  typedef logic signed [7:0] s8_t;
  typedef logic [7:0] u8_t;
  typedef struct packed {
    logic [2:0] hi;
    logic [4:0] lo;
  } pair_t;
  pair_t p;
  assign p = pair_t'({<<{a}});
  assign y_not = ~u8_t'({<<{a}});
  assign y_sext = s8_t'({<<{a}});
  assign y_zext = u8_t'({<<3{a}});
  assign y_lt = s8_t'({<<{a}}) < s8_t'(b);
  assign y_ltu = u8_t'({<<{a}}) < b;
  assign y_xor = u8_t'({<<4{a}}) ^ {p.lo, p.hi};
  assign y_cat = {u8_t'({<<{a}}), u8_t'({<<2{b}})};
endmodule
