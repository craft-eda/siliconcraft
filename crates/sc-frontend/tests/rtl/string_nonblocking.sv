// A nonblocking write of a string variable in a clocked procedure is dropped like a blocking one,
// also with a pure system function in the value; the register is kept.
module string_nonblocking (
    input  logic       clk,
    input  logic [3:0] d,
    output logic [3:0] q
);
  string s;
  always_ff @(posedge clk) begin
    s <= $sformatf("%0d", d);
    q <= d;
  end
endmodule
