// A struct pattern with `default: '0` fills an enum member with the width of the enum, not of
// the unbased unsized literal.
package pk;
  typedef enum logic [1:0] {
    Bist = 2'b00,
    Flush = 2'b01,
    Lookup = 2'b10
  } mode_e;
  typedef struct packed {
    mode_e      mode;
    logic [7:0] index;
    logic       dirty;
  } req_t;
endpackage

module enum_default_pattern (
    input  logic    sel,
    input  pk::req_t a,
    output pk::req_t y,
    output pk::req_t z
);
  assign y = sel ? a : pk::req_t'{default: '0};
  assign z = pk::req_t'{mode: pk::Flush, default: '0};
endmodule
