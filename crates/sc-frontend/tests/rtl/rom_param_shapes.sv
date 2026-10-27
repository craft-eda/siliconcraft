// Constant tables of other shapes (IEEE 1800-2023 6.20.2): an array of structs, a two
// dimensional table, a four-state element with x bits, a descending range and a signed element.
// Each is read with a computed index; an index outside the range reads the default of the
// element type (7.4.5).
module rom_param_shapes (
    input  logic [1:0]        si,
    input  logic              i,
    input  logic [1:0]        j,
    input  logic [1:0]        xi,
    input  logic [2:0]        di,
    input  logic [1:0]        gi,
    output logic [7:0]        sa,
    output logic [3:0]        sb,
    output logic [3:0]        t2,
    output logic [3:0]        xv,
    output logic [7:0]        dv,
    output logic signed [11:0] gv
);
  typedef struct {
    logic [7:0] a;
    logic [3:0] b;
  } ent_t;

  localparam ent_t ST[0:2] = '{'{a: 8'h10, b: 4'h1}, '{a: 8'h20, b: 4'h2}, '{a: 8'h30, b: 4'h3}};
  localparam logic [3:0] T2[0:1][0:2] = '{'{4'h1, 4'h2, 4'h3}, '{4'h4, 4'h5, 4'h6}};
  localparam logic [3:0] X[0:2] = '{4'h1, 4'b1x01, 4'h3};
  localparam logic [7:0] D[3:0] = '{8'h40, 8'h30, 8'h20, 8'h10};
  localparam logic signed [7:0] SG[0:3] = '{-8'sd1, 8'sd2, -8'sd3, 8'sd4};

  assign sa = ST[si].a;
  assign sb = ST[si].b;
  assign t2 = T2[i][j];
  assign xv = X[xi];
  assign dv = D[di];
  assign gv = SG[gi];
endmodule
