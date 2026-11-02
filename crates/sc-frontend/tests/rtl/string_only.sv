// String-only logic: a `string` variable, assignments to it and `$sformat` into it are dropped
// with a note. A string literal used as a packed value is its bit value (IEEE 1800-2023 5.9),
// also when a variable holds it and logic reads the variable.
module string_only (
    input  logic [3:0]  op,
    output logic [3:0]  y,
    output logic [15:0] tag,
    output logic [47:0] name_o
);
  logic [47:0] op_name;
  string label;
  string msg = "init";
  assign tag = "AB";
  assign name_o = op_name;
  always_comb begin
    op_name = "Invalid";
    label = "none";
    y = 4'd0;
    case (op)
      4'd1: begin
        op_name = "DMSRC";
        label = "src";
        y = 4'd5;
      end
      4'd2: begin
        op_name = "DMDST";
        y = 4'd6;
      end
      default: ;
    endcase
    $sformat(label, "%s-%0d", label, op);
    label = {label, "!"};
    $display("%s %s", label, msg);
  end
endmodule
