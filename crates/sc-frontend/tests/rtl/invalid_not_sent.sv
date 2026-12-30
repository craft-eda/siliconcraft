// The statements of `invalid_without_error` and a reversed select where they hold no logic of the
// design: a generate branch that is not taken, a function that nothing calls, a module that
// nothing instantiates, an `initial` procedure and the action of an assertion. None is an error.
module invalid_not_sent #(
    parameter int W = 0
) (
    input  logic       clk,
    input  logic [3:0] a,
    output logic [3:0] y,
    output logic [3:0] z
);
  logic [3:0] v;
  assign v = a;

  if (W > 0) begin : g_part
    assign y = a[0:W];
    always_comb begin
      z = a;
      force {<<{z}} = a;
    end
  end else begin : g_whole
    assign y = ~a;
    assign z = v;
  end

  task automatic poke();
    force {<<{v}} = a;
  endtask

  initial force {>>{v}} = a;

  assert property (@(posedge clk) a != 4'd3)
  else force {<<{v}} = 4'd0;
endmodule

module invalid_not_sent_unused (
    input  logic [3:0] a,
    output logic [3:0] y
);
  always_comb force {<<{y}} = a;
endmodule
