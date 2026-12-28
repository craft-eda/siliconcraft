// A call that reads a variable that the block assigns only after it.
module subprog_effect_early (
    input  logic a,
    output logic y,
    output logic z
);
  function void set();
    z = y;
    y = a;
  endfunction
  always_comb set();
endmodule
