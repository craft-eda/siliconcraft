// A field of a struct-typed parameter is a constant in a procedure condition: only the taken
// branch or case item runs, so a variable assigned and read only in a dead one is no latch,
// and `live` assigned on every live path is no latch either.
package cond_struct_param_pkg;
  typedef struct packed {
    bit RVC;
    bit [3:0] Width;
  } cfg_t;
  localparam cfg_t DefaultCfg = '{RVC: 1'b1, Width: 4'd8};
endpackage

module cond_struct_param #(
    parameter cond_struct_param_pkg::cfg_t Cfg = cond_struct_param_pkg::DefaultCfg
) (
    input  logic [3:0] a,
    input  logic       sel,
    output logic [3:0] y,
    output logic [3:0] z,
    output logic [3:0] w,
    output logic [3:0] v,
    output logic [6:0] seen
);
  logic taken, dead_else, dead_item, dead_sig, dead_def, dead_and, dead_or;
  logic [3:0] wide;
  logic live;
  always_comb begin
    y = a;
    if (!Cfg.RVC) begin
      taken = sel;
      if (taken) y = ~a;
    end
  end

  always_comb begin
    z = a;
    unique case (Cfg.Width)
      4'd8: live = sel;
      default: begin
        live = 1'b0;
        wide = a + 4'd1;
        z = wide;
      end
    endcase
    if (live) z = ~a;
  end

  // A true condition with a dead `else`, a case that takes its default, and a signal item after
  // an item that surely matches.
  always_comb begin
    w = a;
    if (Cfg.RVC) w = ~a;
    else dead_else = sel;
    case (Cfg.Width)
      4'd1: dead_item = sel;
      default: w = w ^ a;
    endcase
    case (Cfg.Width)
      4'd8: w = w | a;
      {3'd0, sel}: dead_sig = sel;
      default: dead_def = sel;
    endcase
  end

  // A parameter field joined with a signal: `&&` with a 0 and `||` with a 1 decide it.
  always_comb begin
    v = a;
    if (sel && !Cfg.RVC) begin
      dead_and = sel;
      v = ~a;
    end
    if (!(Cfg.RVC || sel)) dead_or = sel;
  end
  // The variables are read, so a latch of theirs would be kept with `RTL0204`.
  assign seen = {taken, dead_else, dead_item, dead_sig, dead_def, dead_and, dead_or};
endmodule
