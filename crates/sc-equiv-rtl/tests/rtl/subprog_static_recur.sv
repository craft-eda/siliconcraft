// A recursive call of a static function: the calls would share the variables.
module subprog_static_recur (
    output logic [3:0] y
);
  function logic [3:0] s(input int unsigned n);
    if (n == 0) return 4'd0;
    return s(n - 1) + 4'd1;
  endfunction
  assign y = s(3);
endmodule
