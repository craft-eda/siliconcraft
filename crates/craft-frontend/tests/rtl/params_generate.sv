// Parameters, localparams, type parameters, constant functions, generate loops, conditionals
// and case generate.
module params_generate #(
    parameter int W = 4,
    parameter int N = 3,
    parameter bit WIDE = 1'b1,
    parameter type T = logic [W-1:0]
) (
    input  T            a,
    input  logic [N-1:0] sel,
    output T            y,
    output logic [W-1:0] g,
    output logic [$clog2(N+1)-1:0] depth,
    output logic [W-1:0] chosen
);
  localparam int D = $clog2(N + 1);
  localparam int TWICE = W * 2;

  function automatic int sq(int x);
    return x * x;
  endfunction
  localparam int SQ = sq(N);

  assign y = a;
  assign depth = D;

  // A loop generate: one bit per iteration.
  for (genvar i = 0; i < W; i++) begin : bits
    assign g[i] = a[i] ^ sel[i % N];
  end

  // A conditional generate.
  if (WIDE) begin : wide_sel
    assign chosen = a;
  end else begin : narrow_sel
    assign chosen = ~a;
  end

  // A case generate on a parameter.
  case (N)
    1: begin : one
      wire [W-1:0] unused_one = a;
    end
    3: begin : three
      wire [W-1:0] unused_three = {W{sel[0]}};
    end
    default: begin : many
      wire [W-1:0] unused_many = a;
    end
  endcase
endmodule
