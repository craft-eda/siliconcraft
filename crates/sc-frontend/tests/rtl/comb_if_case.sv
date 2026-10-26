// Combinational procedures: if, else if, case with default, unique and priority checks.
module comb_if_case (
    input  logic [1:0] sel,
    input  logic [3:0] a,
    input  logic [3:0] b,
    input  logic [3:0] c,
    output logic [3:0] y_if,
    output logic [3:0] y_case,
    output logic [3:0] y_unique,
    output logic [3:0] y_prio
);
  always_comb begin
    if (sel == 2'd0) y_if = a;
    else if (sel == 2'd1) y_if = b;
    else y_if = c;
  end

  always_comb begin
    case (sel)
      2'd0: y_case = a;
      2'd1: y_case = b;
      2'd2, 2'd3: y_case = c;
      default: y_case = 4'd0;
    endcase
  end

  always_comb begin
    unique case (sel)
      2'd0: y_unique = a;
      2'd1: y_unique = b;
      2'd2: y_unique = c;
      2'd3: y_unique = 4'd0;
    endcase
  end

  always_comb begin
    priority if (sel[0]) y_prio = a;
    else if (sel[1]) y_prio = b;
    else y_prio = c;
  end
endmodule
