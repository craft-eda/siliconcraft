// unique, unique0, priority (IEEE 1800-2023 12.4.2, 12.5.3); the violation is x in gold (0 in a
// two-state variable).
module comb_unique (
  input logic [1:0] s, input logic c, e, input logic [3:0] a, b,
  output logic [3:0] yu, yu0, yp, yd, yi, ym, yic, y0d, ypd, output bit [3:0] yb
);
  always_comb begin
    yu = 4'd9;
    unique case (s)
      2'b00: yu = a;
      2'b01: yu = b;
    endcase
  end
  always_comb begin
    yu0 = 4'd9;
    unique0 case (s)
      2'b00: yu0 = a;
      2'b01: yu0 = b;
    endcase
  end
  always_comb begin
    yp = 4'd9;
    priority case (s)
      2'b00: yp = a;
      2'b01: yp = b;
    endcase
  end
  always_comb begin
    yd = 4'd9;
    unique casez (s)
      2'b00: yd = a;
      2'b0?: yd = b;
      default: yd = 4'd5;
    endcase
  end
  // two items overlap on 2'b01 (casez)
  always_comb begin
    ym = 4'd9;
    unique casez (s)
      2'b0?: ym = a;
      2'b?1: ym = b;
    endcase
  end
  always_comb begin
    yi = 4'd9;
    unique if (c) yi = a; else if (e) yi = b;
  end
  always_comb begin
    yic = 4'd9;
    unique if (c) yic = a; else if (e) yic = b; else yic = 4'd5;
  end
  // overlap on 2'b01 with a default: unique0 and priority
  always_comb begin
    y0d = 4'd9;
    unique0 casez (s)
      2'b0?: y0d = a;
      2'b?1: y0d = b;
      default: y0d = 4'd5;
    endcase
  end
  always_comb begin
    ypd = 4'd9;
    priority casez (s)
      2'b0?: ypd = a;
      2'b?1: ypd = b;
      default: ypd = 4'd5;
    endcase
  end
  // the same overlap into a two-state variable
  always_comb begin
    yb = 4'd9;
    unique casez (s)
      2'b0?: yb = a;
      2'b?1: yb = b;
      default: yb = 4'd5;
    endcase
  end
endmodule
