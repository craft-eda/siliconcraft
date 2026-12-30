// Two plain `always` blocks on one clock edge write a memory and a vector with nonblocking
// assignments. IEEE 1800-2023 does not say which update comes last (4.7, 10.4.2 example 5).
module ff_two_writers (
  input  logic       clk,
  input  logic       we_a,
  input  logic       we_b,
  input  logic [1:0] at_a,
  input  logic [1:0] at_b,
  input  logic [1:0] d_a,
  input  logic [1:0] d_b,
  output logic [7:0] m,
  output logic [5:0] v,
  output logic [3:0] w,
  output logic [1:0] n
);
  reg [1:0] mem [0:3];
  reg [5:0] vec;
  reg [3:0] own;
  reg [1:0] last;
  // `vec[3:2]` belongs to both blocks, `vec[1:0]` to the first and `vec[5:4]` to the second.
  always @(posedge clk) begin
    if (we_a) begin
      mem[at_a] <= 2'b00;
      mem[at_a] <= d_a;
      vec[3:0] <= {d_a, d_a};
    end
    own[1:0] <= d_a;
    last <= mem[at_a];
  end
  always @(posedge clk) begin
    if (we_b) begin
      mem[at_b] <= d_b;
      vec[5:2] <= {d_b, d_b};
    end
    own[3:2] <= d_b;
  end
  assign m = {mem[3], mem[2], mem[1], mem[0]};
  assign v = vec;
  assign w = own;
  assign n = last;
endmodule
