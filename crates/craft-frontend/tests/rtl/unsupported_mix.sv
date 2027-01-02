// Constructs outside the schema: a class declaration, a wait statement, a display task, a
// wired net, a real variable, case equality and an initial block. slang accepts all of them,
// so the exchange carries a construct record for each.
module unsupported_mix (
    input  logic       clk,
    input  logic       en,
    input  logic       a,
    input  logic       b,
    input  logic [3:0] d,
    output logic [3:0] q,
    output logic       w_o,
    output logic       ceq
);
  class counter;
    int n;
    function void bump();
      n++;
    endfunction
  endclass

  wand w;
  assign w = a;
  assign w = b;
  assign w_o = w;

  real r;
  always_comb r = 1.5;

  always @(posedge clk) begin
    $display("q = %d", q);
    wait (en);
    q <= d;
  end

  assign ceq = (d === 4'bxxxx);

  initial q = 4'd0;
endmodule
