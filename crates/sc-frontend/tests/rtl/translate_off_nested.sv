// A second start comment inside a region is skipped text: the region ends at the first end
// comment, so what follows it is read. One region.
module translate_off_nested (
    input  logic a,
    output logic y
);
  // pragma translate_off
  logic dead_outer;
  // pragma translate_off
  logic dead_inner;
  // pragma translate_on
  logic alive;
  assign alive = a;
  assign y = alive;
  // pragma translate_on
endmodule
