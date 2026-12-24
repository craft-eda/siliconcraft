// An automatic variable starts at the default of its type on each entry (IEEE 1800-2023 6.21,
// Table 6-7), so a bit that was not written has a value: a table filled through an index that is
// a permutation of its elements, and bits that no path writes.
module auto_fresh (
  input  logic [1:0] m,
  input  logic [2:0] i,
  input  logic [2:0] a,
  output logic [2:0] y,
  output logic [1:0] two,
  output logic [1:0] four
);
  function automatic logic [2:0] inverse(input logic [2:0] at, input logic [1:0] key);
    automatic logic [2:0] tab [7:0];
    for (int b = 0; b < 8; b++) tab[3'(b) ^ {key, key[1]}] = 3'(b);
    return tab[at];
  endfunction
  assign y = inverse(i, m);

  always_comb begin
    automatic bit [1:0] p;
    automatic logic [1:0] q;
    if (a[0]) p[0] = a[1];
    if (a[0]) q[0] = a[1];
    two = p;
    four = q;
  end
endmodule
