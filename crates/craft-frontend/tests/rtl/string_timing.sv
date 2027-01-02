// An event control inside the assignment changes the timing of the statements after it, so the
// assignment to a string variable is not dropped.
module string_timing (
    input  logic       clk,
    input  logic [3:0] a,
    output logic [3:0] y
);
  string s;
  always @(posedge clk) begin
    s = @(posedge clk) "x";
    y <= a;
  end
endmodule
