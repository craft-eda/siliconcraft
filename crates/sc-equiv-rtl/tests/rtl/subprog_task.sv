// Output and inout arguments are copied out when the call returns; an automatic local is fresh
// in each call (IEEE 1800-2023 13.5, 6.21).
module subprog_task (
    input  logic [3:0] x,
    input  logic [3:0] y,
    output logic [3:0] s,
    output logic [3:0] d,
    output logic [3:0] io,
    output logic [3:0] loc
);
  task automatic addsub(input logic [3:0] a, input logic [3:0] b, output logic [3:0] sum,
                        output logic [3:0] diff);
    sum  = a + b;
    diff = a - b;
  endtask

  task automatic bump(inout logic [3:0] v);
    v = v + 4'd1;
  endtask

  // The initialiser of an automatic local runs in each call.
  function automatic logic [3:0] seeded(input logic [3:0] a);
    logic [3:0] t = 4'd3;
    t = t + a;
    return t;
  endfunction

  always_comb addsub(x, y, s, d);

  always_comb begin
    logic [3:0] t;
    t = x;
    bump(t);
    bump(t);
    io = t;
  end

  always_comb loc = seeded(x) ^ seeded(y);
endmodule
