// Names of variables in generate blocks: a loop (`g[0].c`), an unnamed loop, an unnamed
// if-generate, a plain named block before them (it must not take a `genblk` number), and an
// escaped identifier that holds a dot and does not collide with a block.
module gen_names (
    input  logic [3:0] a,
    output logic [3:0] y
);
  begin : first
    logic d;
  end
  for (genvar i = 0; i < 2; i++) begin : g
    logic c;
    assign c = a[i];
    assign y[i] = c;
  end
  for (genvar j = 0; j < 2; j++) begin
    logic c;
    assign c = a[2+j];
    assign y[2+j] = c;
  end
  if (1) begin
    logic c;
    assign c = a[0];
  end
  begin : blk
    logic c;
  end
  logic \blk.c ;
  assign \blk.c = a[1];
endmodule
