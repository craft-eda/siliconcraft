// An unpacked struct held in a register.
module init_struct_reg (input logic clk, input logic [3:0] d, output logic [3:0] y);
  typedef struct {
    logic [3:0] f;
    logic [3:0] g;
  } s_t;
  s_t s;
  always_ff @(posedge clk) begin
    s.f <= d;
    s.g <= ~d;
  end
  assign y = s.f;
endmodule
