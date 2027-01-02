// An unpacked struct with two-state and four-state members.
module init_struct_mixed (input logic [3:0] a, output logic [3:0] y);
  typedef struct {
    bit [3:0] f = 4'd5;
    logic [3:0] g;
  } s_t;
  s_t s;
  assign s.g = a;
  assign y = s.g;
endmodule
