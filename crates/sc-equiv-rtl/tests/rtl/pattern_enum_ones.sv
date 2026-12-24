// A default `'1` over an enum: it fills the member in an assignment and is 1 in a cast, and only
// the cast is legal for an enum (IEEE 1800-2023 5.7.1, 6.19.3, 6.24.1, 10.9.2).
module pattern_enum_ones (input logic a, output logic [3:0] y);
  typedef enum logic [2:0] { E0, E1, E7 = 3'd7 } e_t;
  typedef struct packed { logic n; e_t e; } p_t;
  p_t p;
  assign p = '{n: a, default: '1};
  assign y = p;
endmodule
