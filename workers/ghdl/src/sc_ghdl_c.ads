--  Ada bindings to the C++ canonical exchange builder (`builder.h`).
with Interfaces.C; use Interfaces.C;
with System;

package Sc_Ghdl_C is
   type U32 is mod 2**32;
   for U32'Size use 32;
   pragma Convention (C, U32);

   type I32 is range -2**31 .. 2**31 - 1;
   for I32'Size use 32;
   pragma Convention (C, I32);

   type I64 is range -2**63 .. 2**63 - 1;
   for I64'Size use 64;
   pragma Convention (C, I64);

   type U64 is mod 2**64;
   for U64'Size use 64;
   pragma Convention (C, U64);

   No_Idx : constant U32 := U32'Last;

   type Sc_Span is record
      File  : U32;
      Start : U32;
      Stop  : U32;
   end record;
   pragma Convention (C_Pass_By_Copy, Sc_Span);

   Zero_Span : constant Sc_Span := (0, 0, 0);

   type U32_Array is array (Natural range <>) of aliased U32;
   pragma Convention (C, U32_Array);

   type I32_Array is array (Natural range <>) of aliased I32;
   pragma Convention (C, I32_Array);

   type Int_Array is array (Natural range <>) of aliased int;
   pragma Convention (C, Int_Array);

   type Addr_Array is array (Natural range <>) of aliased System.Address;
   pragma Convention (C, Addr_Array);

   --  Files, diagnostics, constructs
   function Add_File
     (B : System.Address; Path : System.Address; Len : U32) return U32;
   pragma Import (C, Add_File, "sc_b_add_file");

   procedure Add_Diag
     (B        : System.Address;
      Severity : int;
      Name     : System.Address;
      Name_Len : U32;
      Msg      : System.Address;
      Msg_Len  : U32;
      Has_Span : int;
      Span     : Sc_Span);
   pragma Import (C, Add_Diag, "sc_b_add_diag");

   function Add_Construct
     (B        : System.Address;
      Ctx      : System.Address;
      Ctx_Len  : U32;
      Name     : System.Address;
      Name_Len : U32;
      Span     : Sc_Span) return U32;
   pragma Import (C, Add_Construct, "sc_b_add_construct");

   --  Types
   function Type_Bits
     (B            : System.Address;
      Width        : U32;
      Is_Signed    : int;
      Four_State   : int;
      Packed_Pairs : System.Address;
      Num_Packed   : U32) return U32;
   pragma Import (C, Type_Bits, "sc_b_type_bits");

   function Type_Array
     (B       : System.Address;
      Elem_Ty : U32;
      Left    : I32;
      Right   : I32) return U32;
   pragma Import (C, Type_Array, "sc_b_type_array");

   function Type_Struct_Begin (B : System.Address) return U32;
   pragma Import (C, Type_Struct_Begin, "sc_b_type_struct_begin");

   procedure Type_Struct_Field
     (B        : System.Address;
      Handle   : U32;
      Name     : System.Address;
      Name_Len : U32;
      Field_Ty : U32);
   pragma Import (C, Type_Struct_Field, "sc_b_type_struct_field");

   function Type_Struct_End (B : System.Address; Handle : U32) return U32;
   pragma Import (C, Type_Struct_End, "sc_b_type_struct_end");

   --  Modules
   procedure Module_Begin
     (B        : System.Address;
      Def_Name : System.Address;
      Def_Len  : U32;
      Span     : Sc_Span);
   pragma Import (C, Module_Begin, "sc_b_module_begin");

   procedure Module_Param
     (B        : System.Address;
      Name     : System.Address;
      Name_Len : U32;
      Val      : System.Address;
      Val_Len  : U32);
   pragma Import (C, Module_Param, "sc_b_module_param");

   procedure Module_Port
     (B        : System.Address;
      Name     : System.Address;
      Name_Len : U32;
      Dir      : int;
      Var_Idx  : U32);
   pragma Import (C, Module_Port, "sc_b_module_port");

   function Module_Var
     (B         : System.Address;
      Name      : System.Address;
      Name_Len  : U32;
      Kind      : int;
      Ty        : U32;
      Init_Expr : U32;
      Keep      : int;
      Span      : Sc_Span) return U32;
   pragma Import (C, Module_Var, "sc_b_module_var");

   procedure Module_Var_Set_Init
     (B : System.Address; Var_Idx : U32; Init_Expr : U32);
   pragma Import (C, Module_Var_Set_Init, "sc_b_module_var_set_init");

   procedure Module_Var_Set_Keep
     (B : System.Address; Var_Idx : U32; Keep : int);
   pragma Import (C, Module_Var_Set_Keep, "sc_b_module_var_set_keep");

   procedure Module_Var_Set_Kind
     (B : System.Address; Var_Idx : U32; Kind : int);
   pragma Import (C, Module_Var_Set_Kind, "sc_b_module_var_set_kind");

   procedure Module_Assign
     (B : System.Address; Lhs : U32; Rhs : U32; Span : Sc_Span);
   pragma Import (C, Module_Assign, "sc_b_module_assign");

   procedure Module_Proc
     (B           : System.Address;
      Proc_Kind   : int;
      Timing_Kind : int;
      Edges       : System.Address;
      Event_Exprs : System.Address;
      Num_Events  : U32;
      Body_Stmt   : U32;
      Span        : Sc_Span);
   pragma Import (C, Module_Proc, "sc_b_module_proc");

   procedure Module_Inst
     (B              : System.Address;
      Name           : System.Address;
      Name_Len       : U32;
      Callee_Mod     : U32;
      Lib_Cell       : System.Address;
      Lib_Cell_Len   : U32;
      Conn_Names     : System.Address;
      Conn_Name_Lens : System.Address;
      Conns          : System.Address;
      Num_Conns      : U32;
      Span           : Sc_Span);
   pragma Import (C, Module_Inst, "sc_b_module_inst");

   function Module_Sub
     (B         : System.Address;
      Name      : System.Address;
      Name_Len  : U32;
      Ret_Var   : U32;
      Arg_Dirs  : System.Address;
      Arg_Vars  : System.Address;
      Num_Args  : U32;
      Body_Stmt : U32;
      Span      : Sc_Span) return U32;
   pragma Import (C, Module_Sub, "sc_b_module_sub");

   function Module_End (B : System.Address) return U32;
   pragma Import (C, Module_End, "sc_b_module_end");

   procedure Add_Top (B : System.Address; Mod_Idx : U32);
   pragma Import (C, Add_Top, "sc_b_add_top");

   --  Expressions
   function Expr_Const
     (B       : System.Address;
      Val_Hex : System.Address;
      Val_Len : U32;
      X_Hex   : System.Address;
      X_Len   : U32;
      Z_Hex   : System.Address;
      Z_Len   : U32;
      Ty      : U32;
      Span    : Sc_Span) return U32;
   pragma Import (C, Expr_Const, "sc_b_expr_const");

   function Expr_Const_U64
     (B : System.Address; Val : U64; Ty : U32; Span : Sc_Span) return U32;
   pragma Import (C, Expr_Const_U64, "sc_b_expr_const_u64");

   function Expr_Ref
     (B : System.Address; Var_Idx : U32; Ty : U32; Span : Sc_Span) return U32;
   pragma Import (C, Expr_Ref, "sc_b_expr_ref");

   function Expr_Unary
     (B : System.Address; Op : int; A : U32; Ty : U32; Span : Sc_Span)
      return U32;
   pragma Import (C, Expr_Unary, "sc_b_expr_unary");

   function Expr_Binary
     (B      : System.Address;
      Op     : int;
      A      : U32;
      B_Expr : U32;
      Ty     : U32;
      Span   : Sc_Span) return U32;
   pragma Import (C, Expr_Binary, "sc_b_expr_binary");

   function Expr_Cond
     (B      : System.Address;
      C      : U32;
      A      : U32;
      B_Expr : U32;
      Ty     : U32;
      Span   : Sc_Span) return U32;
   pragma Import (C, Expr_Cond, "sc_b_expr_cond");

   function Expr_Concat
     (B     : System.Address;
      Items : System.Address;
      Count : U32;
      Ty    : U32;
      Span  : Sc_Span) return U32;
   pragma Import (C, Expr_Concat, "sc_b_expr_concat");

   function Expr_Repl
     (B     : System.Address;
      Count : U32;
      A     : U32;
      Ty    : U32;
      Span  : Sc_Span) return U32;
   pragma Import (C, Expr_Repl, "sc_b_expr_repl");

   function Expr_Conv
     (B         : System.Address;
      Conv_Kind : int;
      A         : U32;
      Ty        : U32;
      Span      : Sc_Span) return U32;
   pragma Import (C, Expr_Conv, "sc_b_expr_conv");

   function Expr_Index
     (B     : System.Address;
      Base  : U32;
      Index : U32;
      Left  : I32;
      Right : I32;
      Elem  : U32;
      Ty    : U32;
      Span  : Sc_Span) return U32;
   pragma Import (C, Expr_Index, "sc_b_expr_index");

   function Expr_Range
     (B     : System.Address;
      Base  : U32;
      Msb   : I64;
      Lsb   : I64;
      Left  : I32;
      Right : I32;
      Elem  : U32;
      Ty    : U32;
      Span  : Sc_Span) return U32;
   pragma Import (C, Expr_Range, "sc_b_expr_range");

   function Expr_Part
     (B        : System.Address;
      Base     : U32;
      Start    : U32;
      Width    : U32;
      Part_Dir : int;
      Left     : I32;
      Right    : I32;
      Elem     : U32;
      Ty       : U32;
      Span     : Sc_Span) return U32;
   pragma Import (C, Expr_Part, "sc_b_expr_part");

   function Expr_Field
     (B         : System.Address;
      Base      : U32;
      Field_Idx : U32;
      Ty        : U32;
      Span      : Sc_Span) return U32;
   pragma Import (C, Expr_Field, "sc_b_expr_field");

   function Expr_Call
     (B        : System.Address;
      Sub_Idx  : U32;
      Args     : System.Address;
      Num_Args : U32;
      Ty       : U32;
      Span     : Sc_Span) return U32;
   pragma Import (C, Expr_Call, "sc_b_expr_call");

   function Expr_Pattern
     (B     : System.Address;
      Items : System.Address;
      Count : U32;
      Ty    : U32;
      Span  : Sc_Span) return U32;
   pragma Import (C, Expr_Pattern, "sc_b_expr_pattern");

   function Expr_Assign
     (B           : System.Address;
      Lhs         : U32;
      Rhs         : U32;
      Nonblocking : int;
      Op          : int;
      Ty          : U32;
      Span        : Sc_Span) return U32;
   pragma Import (C, Expr_Assign, "sc_b_expr_assign");

   function Expr_Unsupported
     (B : System.Address; Use_Idx : U32; Ty : U32; Span : Sc_Span) return U32;
   pragma Import (C, Expr_Unsupported, "sc_b_expr_unsupported");

   --  Statements
   function Stmt_Empty (B : System.Address; Span : Sc_Span) return U32;
   pragma Import (C, Stmt_Empty, "sc_b_stmt_empty");

   function Stmt_Block
     (B : System.Address; Items : System.Address; Count : U32; Span : Sc_Span)
      return U32;
   pragma Import (C, Stmt_Block, "sc_b_stmt_block");

   function Stmt_Expr
     (B : System.Address; Expr_Idx : U32; Span : Sc_Span) return U32;
   pragma Import (C, Stmt_Expr, "sc_b_stmt_expr");

   function Stmt_Local
     (B : System.Address; Var_Idx : U32; Init_Expr : U32; Span : Sc_Span)
      return U32;
   pragma Import (C, Stmt_Local, "sc_b_stmt_local");

   function Stmt_If
     (B         : System.Address;
      Cond      : U32;
      Then_Stmt : U32;
      Else_Stmt : U32;
      Check     : int;
      Span      : Sc_Span) return U32;
   pragma Import (C, Stmt_If, "sc_b_stmt_if");

   function Case_Begin
     (B         : System.Address;
      Case_Kind : int;
      Check     : int;
      Sel       : U32;
      Span      : Sc_Span) return U32;
   pragma Import (C, Case_Begin, "sc_b_case_begin");

   procedure Case_Item
     (B           : System.Address;
      Case_Handle : U32;
      Matches     : System.Address;
      Num_Matches : U32;
      Range_Lo    : System.Address;
      Range_Hi    : System.Address;
      Num_Ranges  : U32;
      Body_Stmt   : U32);
   pragma Import (C, Case_Item, "sc_b_case_item");

   procedure Case_Default
     (B : System.Address; Case_Handle : U32; Default_Stmt : U32);
   pragma Import (C, Case_Default, "sc_b_case_default");

   function Case_End (B : System.Address; Case_Handle : U32) return U32;
   pragma Import (C, Case_End, "sc_b_case_end");

   function Stmt_For
     (B          : System.Address;
      Init_Stmts : System.Address;
      Num_Init   : U32;
      Cond_Expr  : U32;
      Step_Exprs : System.Address;
      Num_Step   : U32;
      Body_Stmt  : U32;
      Span       : Sc_Span) return U32;
   pragma Import (C, Stmt_For, "sc_b_stmt_for");

   function Stmt_While
     (B : System.Address; Cond_Expr : U32; Body_Stmt : U32; Span : Sc_Span)
      return U32;
   pragma Import (C, Stmt_While, "sc_b_stmt_while");

   function Stmt_Break (B : System.Address; Span : Sc_Span) return U32;
   pragma Import (C, Stmt_Break, "sc_b_stmt_break");

   function Stmt_Continue (B : System.Address; Span : Sc_Span) return U32;
   pragma Import (C, Stmt_Continue, "sc_b_stmt_continue");

   function Stmt_Return
     (B : System.Address; Expr_Idx : U32; Span : Sc_Span) return U32;
   pragma Import (C, Stmt_Return, "sc_b_stmt_return");

   function Stmt_Unsupported
     (B : System.Address; Use_Idx : U32; Span : Sc_Span) return U32;
   pragma Import (C, Stmt_Unsupported, "sc_b_stmt_unsupported");

   --  Queries
   function Type_Width (B : System.Address; Ty : U32) return U32;
   pragma Import (C, Type_Width, "sc_b_type_width");

   function Type_Is_Signed (B : System.Address; Ty : U32) return int;
   pragma Import (C, Type_Is_Signed, "sc_b_type_is_signed");

   function Type_Is_Four_State (B : System.Address; Ty : U32) return int;
   pragma Import (C, Type_Is_Four_State, "sc_b_type_is_four_state");

   function Expr_Type (B : System.Address; Expr_Idx : U32) return U32;
   pragma Import (C, Expr_Type, "sc_b_expr_type");

   function Var_Type (B : System.Address; Var_Idx : U32) return U32;
   pragma Import (C, Var_Type, "sc_b_var_type");

   --  Operator / enum constants matching builder.h
   Sev_Error   : constant int := 0;
   Sev_Warning : constant int := 1;
   Sev_Note    : constant int := 2;

   Dir_In    : constant int := 0;
   Dir_Out   : constant int := 1;
   Dir_Inout : constant int := 2;

   Var_Wire     : constant int := 0;
   Var_Tri      : constant int := 1;
   Var_Uwire    : constant int := 2;
   Var_Variable : constant int := 3;
   Var_Local    : constant int := 4;

   Proc_Always_Comb  : constant int := 0;
   Proc_Always_Ff    : constant int := 1;
   Proc_Always_Latch : constant int := 2;
   Proc_Always       : constant int := 3;

   Timing_None     : constant int := 0;
   Timing_Implicit : constant int := 1;
   Timing_Events   : constant int := 2;

   Edge_Pos : constant int := 0;
   Edge_Neg : constant int := 1;
   Edge_Any : constant int := 2;

   Un_Plus   : constant int := 0;
   Un_Neg    : constant int := 1;
   Un_Not    : constant int := 2;
   Un_And_R  : constant int := 3;
   Un_Or_R   : constant int := 4;
   Un_Xor_R  : constant int := 5;
   Un_Nand_R : constant int := 6;
   Un_Nor_R  : constant int := 7;
   Un_Xnor_R : constant int := 8;
   Un_Lnot   : constant int := 9;

   Bin_Add  : constant int := 0;
   Bin_Sub  : constant int := 1;
   Bin_Mul  : constant int := 2;
   Bin_Div  : constant int := 3;
   Bin_Mod  : constant int := 4;
   Bin_Pow  : constant int := 5;
   Bin_And  : constant int := 6;
   Bin_Or   : constant int := 7;
   Bin_Xor  : constant int := 8;
   Bin_Xnor : constant int := 9;
   Bin_Eq   : constant int := 10;
   Bin_Ne   : constant int := 11;
   Bin_Ceq  : constant int := 12;
   Bin_Cne  : constant int := 13;
   Bin_Weq  : constant int := 14;
   Bin_Wne  : constant int := 15;
   Bin_Lt   : constant int := 16;
   Bin_Le   : constant int := 17;
   Bin_Gt   : constant int := 18;
   Bin_Ge   : constant int := 19;
   Bin_Land : constant int := 20;
   Bin_Lor  : constant int := 21;
   Bin_Limp : constant int := 22;
   Bin_Leqv : constant int := 23;
   Bin_Shl  : constant int := 24;
   Bin_Shr  : constant int := 25;
   Bin_Ashl : constant int := 26;
   Bin_Ashr : constant int := 27;

   Conv_Resize : constant int := 0;
   Conv_Keep   : constant int := 1;

   Part_Up   : constant int := 0;
   Part_Down : constant int := 1;

   Case_Normal : constant int := 0;
   Case_Z      : constant int := 1;
   Case_X      : constant int := 2;

   Check_None     : constant int := 0;
   Check_Unique   : constant int := 1;
   Check_Unique0  : constant int := 2;
   Check_Priority : constant int := 3;
end Sc_Ghdl_C;
