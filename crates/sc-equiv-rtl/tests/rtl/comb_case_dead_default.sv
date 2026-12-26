// Cases whose items cover the selector, so that no value takes the `default`: what the text has there
// all the same.
module comb_case_dead_default (
    input  logic       s,
    input  logic [3:0] d,
    output logic [3:0] a,
    output logic [3:0] b,
    output logic [3:0] c
);
  // The value from before the case.
  always_comb begin
    a = 4'h5;
    case (s)
      1'b0: a = d;
      1'b1: a = ~d;
      default: ;
    endcase
  end
  // The value of the default.
  always_comb begin
    b = 4'h5;
    case (s)
      1'b0: b = d;
      1'b1: b = ~d;
      default: b = 4'h6;
    endcase
  end
  // Nothing: no latch.
  always_comb
    case (s)
      1'b0: c = d;
      1'b1: c = ~d;
      default: ;
    endcase
endmodule
