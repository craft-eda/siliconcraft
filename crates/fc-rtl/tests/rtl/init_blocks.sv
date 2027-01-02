// initial and final blocks are ignored; their bodies are not mapped.
module init_blocks (input logic a, output logic y);
  integer f;
  initial begin
    f = $fopen("trace.log", "w");
  end
  final $display("done");
  assign y = a;
endmodule
