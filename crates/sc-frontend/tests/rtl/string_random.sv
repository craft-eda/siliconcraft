// `$random(seed)` writes its seed, so the assignment that calls it is not dropped.
module string_random (
    input  logic [3:0] a,
    output logic [3:0] y
);
  string s;
  int seed;
  always_comb begin
    s = $sformatf("%0d", $random(seed));
    y = a;
  end
endmodule
