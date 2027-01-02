// The attribute keep on registers: bare, with a true integer, with the string "true", with a
// false integer (no keep), on a latch, and an attribute that is ignored.
module keep_attribute (
    input  logic       clk,
    input  logic       en,
    input  logic [3:0] d,
    output logic [3:0] q
);
  (* keep *) logic [3:0] kept_bare;
  (* keep = 1 *) logic kept_one;
  (* keep = "true" *) logic kept_text;
  (* keep = 0 *) logic not_kept_zero;
  (* other *) logic not_kept_other;
  (* keep *) logic kept_latch;

  always_ff @(posedge clk) begin
    kept_bare <= d;
    kept_one <= d[0];
    kept_text <= d[1];
    not_kept_zero <= d[2];
    not_kept_other <= d[3];
  end

  always_latch begin
    if (en) kept_latch = d[0];
  end

  assign q = {kept_latch ^ not_kept_other, not_kept_zero, kept_text ^ kept_one, kept_bare[0]};
endmodule
