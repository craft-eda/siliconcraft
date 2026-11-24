// A shift chain of 16 flops and one output per stage. The reset value of every flop is x, so
// stage k is defined k + 1 steps after the reset: the cover traces of a run have different depths.
module run_shift (
    input  logic clk_i,
    input  logic rst_ni,
    input  logic d_i,
    output logic o0,
    output logic o1,
    output logic o2,
    output logic o3,
    output logic o4,
    output logic o5,
    output logic o6,
    output logic o7,
    output logic o8,
    output logic o9,
    output logic o10,
    output logic o11,
    output logic o12,
    output logic o13,
    output logic o14,
    output logic o15
);
  logic s0;
  logic s1;
  logic s2;
  logic s3;
  logic s4;
  logic s5;
  logic s6;
  logic s7;
  logic s8;
  logic s9;
  logic s10;
  logic s11;
  logic s12;
  logic s13;
  logic s14;
  logic s15;
  always_ff @(posedge clk_i or negedge rst_ni) begin
    if (!rst_ni) begin
      s0 <= 1'bx;
      s1 <= 1'bx;
      s2 <= 1'bx;
      s3 <= 1'bx;
      s4 <= 1'bx;
      s5 <= 1'bx;
      s6 <= 1'bx;
      s7 <= 1'bx;
      s8 <= 1'bx;
      s9 <= 1'bx;
      s10 <= 1'bx;
      s11 <= 1'bx;
      s12 <= 1'bx;
      s13 <= 1'bx;
      s14 <= 1'bx;
      s15 <= 1'bx;
    end else begin
      s0 <= d_i;
      s1 <= s0;
      s2 <= s1;
      s3 <= s2;
      s4 <= s3;
      s5 <= s4;
      s6 <= s5;
      s7 <= s6;
      s8 <= s7;
      s9 <= s8;
      s10 <= s9;
      s11 <= s10;
      s12 <= s11;
      s13 <= s12;
      s14 <= s13;
      s15 <= s14;
    end
  end
  assign o0 = s0;
  assign o1 = s1;
  assign o2 = s2;
  assign o3 = s3;
  assign o4 = s4;
  assign o5 = s5;
  assign o6 = s6;
  assign o7 = s7;
  assign o8 = s8;
  assign o9 = s9;
  assign o10 = s10;
  assign o11 = s11;
  assign o12 = s12;
  assign o13 = s13;
  assign o14 = s14;
  assign o15 = s15;
endmodule
