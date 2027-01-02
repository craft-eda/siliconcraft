// One instance ties the reset value to a constant, another one connects bit 2 of it to an input.
module ff_rst_port_varies_leaf (
    input  logic       clk,
    input  logic       rst_n,
    input  logic [3:0] boot,
    input  logic [3:0] d,
    output logic [3:0] q
);
  always_ff @(posedge clk or negedge rst_n) begin
    if (!rst_n) q <= boot;
    else q <= d;
  end
endmodule

module ff_rst_port_varies (
    input  logic       clk,
    input  logic       rst_n,
    input  logic       start,
    input  logic [3:0] d,
    output logic [3:0] q0,
    output logic [3:0] q1
);
  ff_rst_port_varies_leaf u_tied (
      .boot(4'h9),
      .q(q0),
      .*
  );
  ff_rst_port_varies_leaf u_open (
      .boot({1'b1, start, 2'b01}),
      .q(q1),
      .*
  );
endmodule
