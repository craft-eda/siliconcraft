// An error case, kept to check that the diagnostic of slang survives. `default: '0` assigns an
// integer to an enum member, which slang rejects (NoImplicitConversion). The stand-in of the
// invalid element has the width of the member, so that no width check of the exchange fires
// before that diagnostic is reported.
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
