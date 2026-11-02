// Member initialisers of an unpacked struct (7.2.2): an undriven member reads its initialiser.
module init_struct (input logic [3:0] a, output logic [3:0] y, output logic [3:0] z, output logic [3:0] w);
  typedef struct {
    logic [3:0] f = 4'd5;
    logic [3:0] g = 4'd7;
    logic [3:0] h;
  } s_t;
  s_t s;
  assign s.f = a;
  assign y = s.f;
  assign z = s.g;
  assign w = s.h;
endmodule
