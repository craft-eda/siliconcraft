// A block variable of an always_ff is static: it keeps its value between runs, so it is a
// register. An automatic one is fresh at each run.
module static_local (
    input  logic       clk,
    output logic [3:0] q,
    output logic [3:0] r
);
  always_ff @(posedge clk) begin
    logic [3:0] c;
    automatic logic [3:0] t = 4'd1;
    c = c + t;
    q <= c;
  end

  always_ff @(posedge clk) begin : named
    static logic [3:0] d = 4'd2;
    d = d + 4'd1;
    r <= d;
  end
endmodule
