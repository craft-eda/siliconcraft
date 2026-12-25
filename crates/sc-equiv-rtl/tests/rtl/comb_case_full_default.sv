// A `default` that no value of the selector can take, because the constant items cover all of
// them (IEEE 1800-2023 12.5): it assigns nothing and is no latch.
module comb_case_full_default (
    input  logic       u,
    input  logic       s,
    input  logic [1:0] t,
    input  logic [7:0] d,
    output logic [3:0] y,
    output logic [3:0] z,
    output logic [3:0] w
);
  always_comb
    unique casez ({u, s, t})
      {2'b1?, 2'd3}: y = 4'h1;
      {2'b1?, 2'd2}: y = d[3:0];
      {2'b1?, 2'd1}: y = d[7:4];
      {2'b1?, 2'd0}: y = 4'h2;
      {2'b01, 2'd3}: y = ~d[3:0];
      {2'b01, 2'd2}: y = ~d[7:4];
      {2'b01, 2'd1}: y = 4'h3;
      {2'b01, 2'd0}: y = 4'h4;
      {2'b00, 2'd3}: y = 4'h5;
      {2'b00, 2'd2}: y = d[5:2];
      {2'b00, 2'd1}: y = 4'h6;
      {2'b00, 2'd0}: y = 4'h7;
      default: begin end
    endcase
  // The same for a plain case; the default holds a value that nothing can read.
  always_comb
    case (t)
      2'd0: z = d[3:0];
      2'd1: z = d[7:4];
      2'd2, 2'd3: z = 4'h9;
      default: z = 'x;
    endcase
  // In a list with statements after it.
  always_comb begin
    priority case (s)
      1'b0: w = d[3:0];
      1'b1: w = 4'h0;
      default: ;
    endcase
    if (u) w = w + 4'h1;
  end
endmodule
