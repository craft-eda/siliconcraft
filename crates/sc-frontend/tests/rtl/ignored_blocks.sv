// Constructs that the package's `--ignore-initial`, `--ignore-assertions` and `--ignore-timing`
// are for. Each one is ignored with a note by default, and the body of an initial procedure
// is not read, so the `$fopen` in it is no error.
module ignored_blocks (
    input  logic clk,
    input  logic a,
    output logic y,
    output logic z
);
  integer f;
  initial begin
    f = $fopen("trace.log", "w");
  end
  final $display("done");
  assert property (@(posedge clk) a |-> z);
  always_comb begin
    assert (a || !a);
    z = a;
  end
  assign #1 y = a;
endmodule
