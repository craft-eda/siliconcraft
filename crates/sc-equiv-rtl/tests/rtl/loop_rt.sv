// Loops whose condition reads a signal. Each has a bound that shows in the condition itself: the
// width of the signal, or a constant compare beside it (IEEE 1800-2023 12.7).
module loop_rt (
  input  logic        clk,
  input  logic [2:0]  h,
  input  logic [7:0]  a,
  input  logic [15:0] s,
  output logic [15:0] y_le,
  output logic [3:0]  k_le,
  output logic [2:0]  y_lsd,
  output logic [11:0] y_pack,
  output logic [7:0]  y_jump,
  output logic [4:0]  y_nest,
  output logic [7:0]  y_case,
  output logic [7:0]  q
);
  // The bound is the width of `h`; the loop variable is read after the loop.
  always_comb begin
    int i;
    y_le = '0;
    for (i = 0; i <= h; i++) y_le[i*2 +: 2] = 2'b11;
    k_le = i[3:0];
  end

  // The condition reads a flag that the body sets, downwards.
  function automatic logic [2:0] lsd(input logic [7:0] v);
    logic [2:0] enc;
    integer i;
    logic done;
    done = 0;
    enc = 3'd7;
    for (i = 6; i >= 0 && done == 0; i = i - 1) begin
      if (v[i+1] != v[i]) begin
        enc = 3'(6 - i);
        done = 1;
      end else if (i == 0) begin
        enc = 3'd7;
        done = 1;
      end
    end
    return enc;
  endfunction
  assign y_lsd = lsd(a);

  // The bound of the second loop is a variable of the first one.
  function automatic logic [11:0] pack(input logic [15:0] str);
    integer j = 0;
    for (integer i = 0; i < 4; i = i + 1) if (str[i*4 +: 4] != 0) j = i;
    pack = '0;
    for (integer i = 0; i < 4 && i <= j; i = i + 1) pack[i*3 +: 3] = str[4*(j-i) +: 3];
  endfunction
  assign y_pack = pack(s);

  // Jumps under a signal in a loop with a run-time bound.
  always_comb begin
    y_jump = '0;
    for (int i = 0; i <= h; i++) begin
      if (a[i]) continue;
      if (s[i]) break;
      y_jump[i] = 1'b1;
    end
  end

  // Both loops have a run-time bound; that of the inner one reads the outer variable too.
  always_comb begin
    y_nest = '0;
    for (int i = 0; i < h[1:0]; i++)
      for (int j = 0; j <= i && !a[j]; j++) y_nest += 5'(s[3:0]);
  end

  // A loop with a run-time bound in one arm of a case.
  always_comb begin
    y_case = 8'h0f;
    case (a[1:0])
      2'd0: for (int i = 4; i != h && i < 8; i++) y_case[i] = 1'b1;
      2'd1: y_case = s[7:0];
      default: ;
    endcase
  end

  always_ff @(posedge clk) begin
    for (int i = 0; i <= h; i++) q[i] <= a[i];
    for (int i = 7; i > h; i--) q[i] <= s[i];
  end
endmodule
