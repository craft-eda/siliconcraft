// Checked cases on a constant selector (IEEE 1800-2023 12.5, 12.5.3): one item runs and the others
// are dead, unless the constant violates the check.
module comb_case_const_checked (
    input  logic [3:0] a,
    output logic [3:0] y,
    output logic [3:0] z,
    output logic [3:0] w,
    output logic [3:0] v
);
  localparam bit [1:0] SEL = 2'b10;
  function automatic logic [3:0] pick(int n, logic [3:0] d);
    unique case (n)
      1: pick = d + 4'd1;
      2: pick = d + 4'd2;
      4: pick = d + 4'd4;
    endcase
  endfunction
  // `z` is assigned in the live item only.
  always_comb
    unique case (SEL)
      2'b01: y = 4'd3;
      2'b10: begin y = pick(4, a); z = ~a; end
      default: y = 4'd5;
    endcase
  // Two items match: a violation.
  always_comb
    unique casez (SEL)
      2'b1?: w = a;
      2'b10: w = 4'd1;
      default: w = 4'd2;
    endcase
  // The first of them runs.
  always_comb
    priority casez (SEL)
      2'b0?: v = 4'd3;
      2'b1?: v = a;
      2'b10: v = 4'd1;
    endcase
endmodule
