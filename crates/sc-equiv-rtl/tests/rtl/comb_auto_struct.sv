// An automatic local of an unpacked struct type without an initial value takes the member
// defaults (7.2.2) on each entry to its block (6.21).
typedef struct {
  logic [3:0] f = 4'd5;
  logic [3:0] g;
} comb_auto_struct_t;
module comb_auto_struct (
    input  logic [3:0] a,
    output logic [3:0] y
);
  always_comb begin
    automatic comb_auto_struct_t s;
    s.g = a;
    y = s.f + s.g;
  end
endmodule
