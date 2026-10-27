// A struct field with an initial value: the exchange carries it.
module struct_init (
    input  logic [3:0] a,
    output logic [3:0] y
);
  typedef struct {
    logic [3:0] f = 4'd5;
    logic       g;
  } s_t;
  s_t s;
  assign s.f = a;
  assign s.g = 1'b0;
  assign y = s.f;
endmodule
