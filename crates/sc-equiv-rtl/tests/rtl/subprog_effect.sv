// Calls as statements of functions and tasks that write variables of the module (IEEE 1800-2023
// 13.3, 13.4.1): the statements of the body act in order at the call.
module subprog_effect (
    input  logic [1:0] s,
    input  logic [3:0] a,
    input  logic       en,
    output logic [3:0] d,
    output logic       load,
    output logic       ready,
    output logic [3:0] n,
    output logic [3:0] p,
    output logic [3:0] e
);
  function void take();
    ready = 1'b1;
    if (en) begin
      d    = a + 4'(ready);
      load = 1'b1;
    end
  endfunction

  always_comb begin
    d     = 4'h5;
    load  = 1'b0;
    ready = 1'b0;
    unique case (s)
      2'b00: take();
      2'b01: begin
        d = 4'h9;
        if (a[0]) take();
      end
      2'b10: begin
        take();
        d = d + 4'h1;
      end
      default: ;
    endcase
  end

  // A call inside a call, an output argument, a return in front of a write, and a part.
  function automatic void bump(input logic [3:0] by);
    n = n + by;
    if (by[0]) return;
    n[3] = 1'b1;
  endfunction
  task automatic twice(input logic [3:0] by, output logic [3:0] last);
    bump(by);
    last = n;
    bump(by ^ 4'h3);
  endtask
  always_comb begin
    n = a;
    twice({2'b00, s}, p);
    if (en) bump(p);
  end

  // The variable has no value before the call.
  function automatic void set_e();
    e = {2{s}};
    e[0] = e[3] ^ a[0];
  endfunction
  always_comb set_e();
endmodule
