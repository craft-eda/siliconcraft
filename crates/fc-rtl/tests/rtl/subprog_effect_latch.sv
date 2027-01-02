// A call that writes a variable of the module on some paths only.
module subprog_effect_latch (
    input  logic en,
    input  logic a,
    output logic y
);
  function void set();
    if (en) y = a;
  endfunction
  always_comb set();
endmodule
