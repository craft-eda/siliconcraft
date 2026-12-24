// A `return` under a signal in loops whose condition reads a signal (IEEE 1800-2023 12.8): the
// path that returned runs no step, so a counter that outlives the loop keeps its value.
module loop_rt_return (
  input  logic [3:0] a,
  input  logic [1:0] n,
  input  logic       c,
  output logic [2:0] k_task,
  output logic [2:0] k_brk,
  output logic [2:0] k_two,
  output logic [3:0] y_uniq
);
  task automatic first(input logic [3:0] v, input logic [1:0] m, output logic [2:0] k);
    for (k = 0; k <= m; k++) if (v[k[1:0]]) return;
  endtask
  always_comb first(a, n, k_task);

  // A break in front of the return, with a constant bound.
  task automatic both(input logic [3:0] v, input logic s, output logic [2:0] k);
    for (k = 0; k < 4; k++) begin
      if (v[k[1:0]] && s) break;
      if (v[k[1:0]]) return;
    end
    k = k + 3'd1;
  endtask
  always_comb both(a, c, k_brk);

  // Statements after the loop see the paths that did not return.
  function automatic logic [2:0] two(input logic [3:0] v, input logic [1:0] m);
    logic [2:0] s;
    s = 0;
    for (int i = 0; i <= m; i++) begin
      if (v[i]) return 3'(i);
      s = s + 3'd2;
    end
    return s;
  endfunction
  assign k_two = two(a, n);

  // A `unique case` that covers its selector, in a loop with a run-time bound.
  always_comb begin
    y_uniq = '0;
    for (int i = 0; i <= n; i++)
      unique case ({a[i], c})
        2'b00: y_uniq[i] = 1'b1;
        2'b01: continue;
        2'b10: break;
        2'b11: y_uniq = ~y_uniq;
      endcase
  end
endmodule
