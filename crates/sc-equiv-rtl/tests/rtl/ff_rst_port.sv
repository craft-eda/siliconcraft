// The reset value comes through input ports that each instance ties to a constant: another one in each
// instance, through a module between them, with an operator, and beside bits that are constant in the module
// or have no reset.
module ff_rst_port_leaf #(
    parameter int unsigned W = 6
) (
    input  logic         clk,
    input  logic         rst_n,
    input  logic [W-1:0] boot,
    input  logic [  7:0] d,
    output logic [  7:0] q,
    output logic [W-1:0] p,
    output logic [  2:0] s
);
  logic [W-1:0] next;
  assign next = boot + W'(3);
  // Bits 4 to 2 have a reset, the others hold while it is active.
  logic [5:0] part;
  assign s = part[4:2];
  always_ff @(posedge clk or negedge rst_n) begin
    if (~rst_n) begin
      q <= {boot[3:0], 2'b10, boot[5:4]};
      p <= next;
      part[4:2] <= boot[2:0];
    end else begin
      q <= d;
      p <= q[W-1:0];
      part <= d[5:0];
    end
  end
endmodule

module ff_rst_port_mid (
    input  logic        clk,
    input  logic        rst_n,
    input  logic [15:0] boot,
    input  logic [ 7:0] d,
    output logic [ 7:0] q,
    output logic [ 5:0] p,
    output logic [ 2:0] s
);
  ff_rst_port_leaf u_leaf (
      .boot(boot[9:4]),
      .*
  );
endmodule

module ff_rst_port (
    input  logic       clk,
    input  logic       rst_n,
    input  logic [7:0] d,
    output logic [7:0] q0,
    output logic [7:0] q1,
    output logic [5:0] p0,
    output logic [5:0] p1,
    output logic [2:0] s0,
    output logic [2:0] s1
);
  localparam logic [15:0] Boot = 16'h1a70;
  ff_rst_port_mid u_mid (
      .boot(Boot),
      .q(q0),
      .p(p0),
      .s(s0),
      .*
  );
  ff_rst_port_leaf u_leaf (
      .boot(6'h15),
      .q(q1),
      .p(p1),
      .s(s1),
      .*
  );
endmodule
