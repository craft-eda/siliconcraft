// A replication whose count is a constant expression that is zero (the cva6 csr_regfile shape:
// `{{64 - Cfg.XLEN{1'b0}}, d}` with XLEN 64) is an empty operand of its concatenation
// (IEEE 1800-2023 11.4.12.1, p. 287); slang gives it the void type.
module comb_repl_zero #(
    parameter int W = 8
) (
    input  logic [7:0] d,
    input  logic       s,
    output logic [7:0] y,
    output logic [7:0] z
);
  typedef struct packed {
    logic [3:0] hi;
    logic [3:0] lo;
  } p_t;
  p_t r;
  always_comb begin
    r = {{8 - W{1'b0}}, d};
    if (s) r.lo = 4'h0;
  end
  assign y = r;
  assign z = {{W - 8{1'b1}}, d};
endmodule
