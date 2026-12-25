// Registers that are members of a packed struct variable, whose other members are combinational.
package ff_struct_part_pkg;
  typedef struct packed {
    logic            start;
    logic [1:0][2:0] evt;
    logic            done;
    logic            busy;
    logic [3:0]      sw;
  } flags_t;
endpackage

module ff_struct_part
  import ff_struct_part_pkg::*;
(
    input  logic       clk,
    input  logic       rst_n,
    input  logic       go,
    input  logic [5:0] d,
    output flags_t     flags_o
);
  assign flags_o.done = go;
  always_comb flags_o.sw[3] = d[5];
  always_ff @(posedge clk or negedge rst_n)
    if (!rst_n) begin
      flags_o.start <= 1'b0;
      flags_o.busy  <= 1'b0;
    end else begin
      flags_o.start <= go;
      flags_o.busy  <= flags_o.start;
    end
  always_ff @(posedge clk or negedge rst_n)
    if (!rst_n) flags_o.evt <= '0;
    else flags_o.evt <= d;
  always_ff @(posedge clk or negedge rst_n)
    if (!rst_n) flags_o.sw[2:0] <= '0;
    else flags_o.sw[2:0] <= d[2:0];
endmodule
