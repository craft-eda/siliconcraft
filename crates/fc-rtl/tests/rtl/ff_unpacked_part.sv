// Registers that are members of an unpacked struct variable, one of them an array of structs.
module ff_unpacked_part (
    input  logic       clk,
    input  logic       rst_n,
    input  logic       en,
    input  logic [2:0] d,
    output logic [6:0] y
);
  typedef struct {
    struct {logic value;} on;
    struct {struct {logic [2:0] value;} part;} regs[2];
  } storage_t;
  storage_t s;
  always_ff @(posedge clk or negedge rst_n)
    if (!rst_n) s.on.value <= 1'b0;
    else s.on.value <= en;
  for (genvar i = 0; i < 2; i++) begin : g_regs
    always_ff @(posedge clk or negedge rst_n)
      if (!rst_n) s.regs[i].part.value <= '0;
      else if (en) s.regs[i].part.value <= d;
  end
  assign y = {s.on.value, s.regs[1].part.value, s.regs[0].part.value};
endmodule
