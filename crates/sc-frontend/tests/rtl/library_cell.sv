// An instance of a module that the RTL does not define is a library cell: the exchange names
// the cell and the pin of each connection. A net declaration assignment is the init of its net.
module library_cell (
    input  logic       a,
    input  logic       b,
    output logic       y,
    output logic       z
);
  wire w = a & b;
  NAND2_X1 u_nand (.A(a), .B(b), .ZN(y));
  BUF_X1 u_buf (.A(w), .Z(z), .EN());
endmodule
