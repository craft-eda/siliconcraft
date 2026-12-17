--  GHDL AST + elaboration walker emitting canonical `sc-slang-exchange` v1.
with Interfaces; use Interfaces;
with Ada.Unchecked_Conversion;
with Ada.Text_IO;

with Types; use Types;
with Name_Table;
with Str_Table;
with Std_Names;
with Files_Map;
with Libraries;
with Flags;
with Errorout;
with Errorout.Memory;
with Grt.Types; use Grt.Types;

with Libghdl;

with Vhdl.Nodes; use Vhdl.Nodes;
with Vhdl.Utils; use Vhdl.Utils;
with Vhdl.Scanner;
with Vhdl.Canon;
with Vhdl.Sem_Lib;
with Vhdl.Configuration;
with Vhdl.Std_Package;
with Vhdl.Ieee.Std_Logic_1164;
with Vhdl.Ieee.Numeric;
with Vhdl.Evaluation;

with Elab.Memtype; use Elab.Memtype;
with Elab.Vhdl_Context; use Elab.Vhdl_Context;
with Elab.Vhdl_Objtypes; use Elab.Vhdl_Objtypes;
with Elab.Vhdl_Values; use Elab.Vhdl_Values;
with Elab.Vhdl_Types;
with Elab.Vhdl_Insts;

with Sc_Ghdl_C; use Sc_Ghdl_C;

package body Sc_Ghdl_Elab is

   ---------------------------------------------------------------------------
   --  Low-level C string & hex helpers
   ---------------------------------------------------------------------------

   function C_Str (Addr : System.Address; Len : unsigned) return String is
      N : constant Natural := Natural (Len);
   begin
      if N = 0 then
         return "";
      end if;
      declare
         S : String (1 .. N);
         for S'Address use Addr;
         pragma Import (Ada, S);
      begin
         return S;
      end;
   end C_Str;

   function To_Lower (S : String) return String is
      R : String := S;
   begin
      for I in R'Range loop
         if R (I) in 'A' .. 'Z' then
            R (I) := Character'Val (Character'Pos (R (I)) + 32);
         end if;
      end loop;
      return R;
   end To_Lower;

   function Ident_Str (Id : Name_Id) return String is
   begin
      if Id = Null_Identifier then
         return "";
      end if;
      return Name_Table.Image (Id);
   end Ident_Str;

   function Node_Name (N : Node) return String is
   begin
      if N = Null_Node then
         return "";
      end if;
      return Ident_Str (Get_Identifier (N));
   end Node_Name;

   function Str_Addr (S : String) return System.Address is
   begin
      if S'Length = 0 then
         return System.Null_Address;
      end if;
      return S (S'First)'Address;
   end Str_Addr;

   function Int_Image (V : Int64) return String is
      S : constant String := Int64'Image (V);
   begin
      if S'Length > 0 and then S (S'First) = ' ' then
         return S (S'First + 1 .. S'Last);
      end if;
      return S;
   end Int_Image;

   Hex_Digits : constant array (0 .. 15) of Character := "0123456789abcdef";

   ---------------------------------------------------------------------------
   --  File table: maps GHDL Source_File_Entry -> exchange file index
   ---------------------------------------------------------------------------

   Max_Files : constant := 4096;
   type File_Map_Entry is record
      Sfe      : Source_File_Entry := No_Source_File_Entry;
      File_Idx : U32 := 0;
   end record;

   File_Map     : array (1 .. Max_Files) of File_Map_Entry;
   Num_Files    : Natural := 0;
   Last_Work_Id : Name_Id := Null_Identifier;

   function Lookup_File (Sfe : Source_File_Entry; Found : out Boolean) return U32 is
   begin
      for I in 1 .. Num_Files loop
         if File_Map (I).Sfe = Sfe then
            Found := True;
            return File_Map (I).File_Idx;
         end if;
      end loop;
      Found := False;
      return 0;
   end Lookup_File;

   function Loc_To_Span (Loc : Location_Type) return Sc_Span is
      Sfe   : Source_File_Entry;
      Pos   : Source_Ptr;
      Found : Boolean;
      Fidx  : U32;
   begin
      if Loc = No_Location or else Loc = Location_Nil then
         return Zero_Span;
      end if;
      Files_Map.Location_To_File_Pos (Loc, Sfe, Pos);
      if Sfe = No_Source_File_Entry then
         return Zero_Span;
      end if;
      Fidx := Lookup_File (Sfe, Found);
      if not Found then
         return Zero_Span;
      end if;
      declare
         Off : constant U32 := (if Pos > 0 then U32 (Pos) else 0);
      begin
         return (File => Fidx, Start => Off, Stop => Off);
      end;
   end Loc_To_Span;

   function Node_Span (N : Node) return Sc_Span is
   begin
      if N = Null_Node then
         return Zero_Span;
      end if;
      return Loc_To_Span (Get_Location (N));
   end Node_Span;

   ---------------------------------------------------------------------------
   --  Diagnostics & constructs helpers
   ---------------------------------------------------------------------------

   procedure Emit_Diag
     (B        : System.Address;
      Sev      : int;
      Name     : String;
      Msg      : String;
      Has_Span : Boolean;
      Span     : Sc_Span)
   is
      N_Buf : aliased constant String := Name;
      M_Buf : aliased constant String := Msg;
   begin
      Add_Diag
        (B,
         Sev,
         Str_Addr (N_Buf), U32 (N_Buf'Length),
         Str_Addr (M_Buf), U32 (M_Buf'Length),
         (if Has_Span then 1 else 0),
         Span);
   end Emit_Diag;

   function Emit_Construct
     (B    : System.Address;
      Ctx  : String;
      Name : String;
      Span : Sc_Span) return U32
   is
      C_Buf : aliased constant String := Ctx;
      N_Buf : aliased constant String := Name;
   begin
      return Add_Construct
        (B,
         Str_Addr (C_Buf), U32 (C_Buf'Length),
         Str_Addr (N_Buf), U32 (N_Buf'Length),
         Span);
   end Emit_Construct;

   procedure Flush_Ghdl_Diagnostics (B : System.Address) is
      use Errorout;
      use Errorout.Memory;
      Cnt : constant Error_Index := Get_Nbr_Messages;
   begin
      for I in 1 .. Cnt loop
         declare
            Rec   : constant Error_Message := Get_Error_Record (I);
            Msg   : constant String := Get_Error_Message (I);
            Sev   : int;
            Dname : String (1 .. 64) := (others => ' ');
            Dlen  : Natural := 0;
            Found : Boolean := False;
            Fidx  : U32 := 0;
            Span  : Sc_Span := Zero_Span;
            Has_S : Boolean := False;
         begin
            if Rec.Id = Msgid_Error or else Rec.Id = Msgid_Fatal then
               Sev := Sev_Error;
               Dname (1 .. 9) := "GhdlError";
               Dlen := 9;
            elsif Rec.Id = Msgid_Note then
               Sev := Sev_Note;
               Dname (1 .. 8) := "GhdlNote";
               Dlen := 8;
            else
               Sev := Sev_Warning;
               declare
                  Wimg : constant String :=
                    (if Rec.Id in Msgid_Warnings then
                        "GhdlWarn_" & Warning_Image (Rec.Id)
                     else "GhdlWarning");
                  L : constant Natural := Natural'Min (Wimg'Length, Dname'Length);
               begin
                  Dname (1 .. L) := Wimg (Wimg'First .. Wimg'First + L - 1);
                  Dlen := L;
               end;
            end if;

            if Rec.File /= No_Source_File_Entry then
               Fidx := Lookup_File (Rec.File, Found);
               if Found then
                  Has_S := True;
                  if Rec.Line > 0 then
                     declare
                        Lpos : constant Source_Ptr :=
                          Files_Map.File_Line_To_Position (Rec.File, Rec.Line);
                        Start_Off : U32 := 0;
                        End_Off   : U32 := 0;
                     begin
                        if Lpos /= Source_Ptr_Bad then
                           Start_Off := U32 (Natural (Lpos) + Rec.Offset);
                           End_Off := Start_Off + U32 (Rec.Length);
                        end if;
                        Span := (File => Fidx, Start => Start_Off, Stop => End_Off);
                     end;
                  else
                     Span := (File => Fidx, Start => 0, Stop => 0);
                  end if;
               end if;
            end if;

            Emit_Diag (B, Sev, Dname (1 .. Dlen), Msg, Has_S, Span);
         end;
      end loop;
      Clear_Errors;
   end Flush_Ghdl_Diagnostics;

   ---------------------------------------------------------------------------
   --  Init & library preloading (runs before the sandbox)
   ---------------------------------------------------------------------------

   procedure Preload_Unit (Lib : Iir_Library_Declaration; Name : String) is
      Id   : constant Name_Id := Name_Table.Get_Identifier (Name);
      Prim : Iir_Design_Unit;
      Body_U : Iir_Design_Unit;
   begin
      if Lib = Null_Iir then
         return;
      end if;
      Prim := Libraries.Find_Primary_Unit (Lib, Id);
      if Prim /= Null_Iir then
         Vhdl.Sem_Lib.Load_Design_Unit (Prim, Libraries.Command_Line_Location);
         Body_U := Libraries.Find_Secondary_Unit (Prim, Null_Identifier);
         if Body_U /= Null_Iir then
            Vhdl.Sem_Lib.Load_Design_Unit (Body_U, Libraries.Command_Line_Location);
         end if;
      end if;
   exception
      when others =>
         null;
   end Preload_Unit;

   function Sc_Ghdl_Init
     (Prefix      : System.Address;
      Prefix_Len  : unsigned;
      Std_Flag    : System.Address;
      Std_Len     : unsigned;
      Relaxed     : int;
      Error_Limit : unsigned) return int
   is
      Pfx_Str : constant String := C_Str (Prefix, Prefix_Len);
      Std_Str : constant String := C_Str (Std_Flag, Std_Len);
      Pfx_Ptr : aliased constant String := Pfx_Str;
      Std_Ptr : aliased constant String := Std_Str;
      Rel_Opt : aliased constant String := "-frelaxed";
      function To_Thin is new Ada.Unchecked_Conversion
        (System.Address, Thin_String_Ptr);
      Rc : Integer;
      Ieee_Lib : Iir_Library_Declaration;
   begin
      Num_Files := 0;
      Last_Work_Id := Null_Identifier;

      Errorout.Memory.Install_Handler;
      Errorout.Max_Nbr_Errors := Natural (Error_Limit);

      Libghdl.Set_Exec_Prefix (To_Thin (Str_Addr (Pfx_Ptr)), Pfx_Ptr'Length);
      Libghdl.Set_Hooks_For_Analysis;

      Rc := Libghdl.Set_Option (To_Thin (Str_Addr (Std_Ptr)), Std_Ptr'Length);
      if Rc /= 0 then
         return -1;
      end if;
      if Relaxed /= 0 then
         Rc := Libghdl.Set_Option (To_Thin (Str_Addr (Rel_Opt)), Rel_Opt'Length);
         if Rc /= 0 then
            return -2;
         end if;
      end if;

      --  Enable translate_off comments (`-- synthesis translate_off` / `-- pragma`).
      Vhdl.Scanner.Flag_Comment_Keyword := True;
      Vhdl.Scanner.Flag_Pragma_Comment := True;

      --  Match ghdlsynth elaboration setup.
      Flags.Flag_Elaborate := True;
      Flags.Flag_Elaborate_With_Outdated := True;
      Vhdl.Canon.Canon_Flag_Concurrent_Stmts := False;
      Vhdl.Canon.Canon_Flag_Add_Suspend_State := False;

      --  Load std library and configure library search paths from prefix.
      Rc := Libghdl.Analyze_Init_Status;
      if Rc /= 0 then
         return -3;
      end if;

      --  Preload standard & IEEE packages before the sandbox locks the filesystem.
      Preload_Unit (Libraries.Std_Library, "textio");
      Preload_Unit (Libraries.Std_Library, "env");

      Ieee_Lib := Libraries.Get_Library
        (Name_Table.Get_Identifier ("ieee"), Libraries.Command_Line_Location);
      if Ieee_Lib /= Null_Iir then
         Preload_Unit (Ieee_Lib, "std_logic_1164");
         Preload_Unit (Ieee_Lib, "numeric_std");
         Preload_Unit (Ieee_Lib, "numeric_bit");
         Preload_Unit (Ieee_Lib, "numeric_std_unsigned");
         Preload_Unit (Ieee_Lib, "numeric_bit_unsigned");
         Preload_Unit (Ieee_Lib, "math_real");
         Preload_Unit (Ieee_Lib, "std_logic_textio");
         Preload_Unit (Ieee_Lib, "std_logic_arith");
         Preload_Unit (Ieee_Lib, "std_logic_unsigned");
         Preload_Unit (Ieee_Lib, "std_logic_signed");
         Preload_Unit (Ieee_Lib, "std_logic_misc");
      end if;

      --  Create an empty default `work` library in memory so it never touches disk.
      Libraries.Work_Library_Name := Std_Names.Name_Work;
      Libraries.Load_Work_Library (Empty => True);

      Errorout.Memory.Clear_Errors;
      Errorout.Nbr_Errors := 0;
      return 0;
   exception
      when others =>
         return -99;
   end Sc_Ghdl_Init;

   function Sc_Ghdl_Add_Source
     (Builder  : System.Address;
      Lib      : System.Address;
      Lib_Len  : unsigned;
      Path     : System.Address;
      Path_Len : unsigned;
      Text     : System.Address;
      Text_Len : unsigned) return unsigned
   is
      Lib_Name  : constant String := To_Lower (C_Str (Lib, Lib_Len));
      Path_Str  : constant String := C_Str (Path, Path_Len);
      Text_Str  : constant String := C_Str (Text, Text_Len);
      P_Buf     : aliased constant String := Path_Str;
      File_Idx  : U32;
      Lib_Id    : Name_Id;
      Sfe       : Source_File_Entry;
      D_File    : Iir_Design_File;
      Design    : Iir;
      Next_D    : Iir;
      Prev_Errs : constant Natural := Errorout.Nbr_Errors;
   begin
      File_Idx := Add_File (Builder, Str_Addr (P_Buf), U32 (P_Buf'Length));

      if Lib_Name'Length = 0 or else Lib_Name = "work" then
         Lib_Id := Std_Names.Name_Work;
      else
         Lib_Id := Name_Table.Get_Identifier (Lib_Name);
      end if;
      Last_Work_Id := Lib_Id;
      Libraries.Work_Library_Name := Lib_Id;
      Libraries.Load_Work_Library (Empty => True);

      Sfe := Files_Map.Reserve_Source_File
        (Null_Identifier,
         Name_Table.Get_Identifier (Path_Str),
         Source_Ptr (Text_Str'Length + 2));
      declare
         Buf : constant File_Buffer_Acc := Files_Map.Get_File_Source (Sfe);
      begin
         for I in Text_Str'Range loop
            Buf (Source_Ptr (I - Text_Str'First)) := Text_Str (I);
         end loop;
         Files_Map.Set_File_Length (Sfe, Source_Ptr (Text_Str'Length));
      end;
      if Num_Files < Max_Files then
         Num_Files := Num_Files + 1;
         File_Map (Num_Files) := (Sfe => Sfe, File_Idx => File_Idx);
      end if;

      D_File := Vhdl.Sem_Lib.Load_File (Sfe);
      if D_File /= Null_Iir and then Errorout.Nbr_Errors = Prev_Errs then
         Design := Get_First_Design_Unit (D_File);
         while Design /= Null_Iir loop
            Next_D := Get_Chain (Design);
            Set_Chain (Design, Null_Iir);
            Libraries.Add_Design_Unit_Into_Library (Design);
            Design := Next_D;
         end loop;
         Free_Iir (D_File);
      end if;

      return unsigned (File_Idx);
   exception
      when Errorout.Compilation_Error =>
         return unsigned (File_Idx);
   end Sc_Ghdl_Add_Source;

   procedure Sc_Ghdl_Add_Generic
     (Name     : System.Address;
      Name_Len : unsigned;
      Val      : System.Address;
      Val_Len  : unsigned)
   is
      N_Str : constant String := C_Str (Name, Name_Len);
      V_Str : constant String := C_Str (Val, Val_Len);
   begin
      Vhdl.Configuration.Add_Generic_Override (N_Str, V_Str);
   end Sc_Ghdl_Add_Generic;

   ---------------------------------------------------------------------------
   --  Type conversion: GHDL Elab Type_Acc + AST Node -> exchange Type index
   ---------------------------------------------------------------------------

   function Is_Signed_Vector_Ast (Ast_Ty : Node) return Boolean is
      Base : Node;
   begin
      if Ast_Ty = Null_Node then
         return False;
      end if;
      Base := Get_Base_Type (Ast_Ty);
      if Base = Null_Node then
         return False;
      end if;
      if Base = Vhdl.Ieee.Numeric.Numeric_Std_Signed_Type
        or else Base = Vhdl.Ieee.Numeric.Numeric_Bit_Signed_Type
      then
         return True;
      end if;
      declare
         Decl : constant Node := Get_Type_Declarator (Base);
      begin
         if Decl /= Null_Node and then To_Lower (Node_Name (Decl)) = "signed" then
            return True;
         end if;
      end;
      return False;
   end Is_Signed_Vector_Ast;

   function Is_Enum_User_Type (Ast_Ty : Node) return Boolean is
      Base : Node;
   begin
      if Ast_Ty = Null_Node then
         return False;
      end if;
      Base := Get_Base_Type (Ast_Ty);
      if Base = Null_Node
        or else Get_Kind (Base) /= Iir_Kind_Enumeration_Type_Definition
      then
         return False;
      end if;
      if Base = Vhdl.Std_Package.Boolean_Type_Definition
        or else Base = Vhdl.Std_Package.Bit_Type_Definition
        or else Base = Vhdl.Std_Package.Character_Type_Definition
        or else Base = Vhdl.Std_Package.Severity_Level_Type_Definition
        or else Base = Vhdl.Ieee.Std_Logic_1164.Std_Ulogic_Type
      then
         return False;
      end if;
      return True;
   end Is_Enum_User_Type;

   --  Track user enum types already noted so we emit one note per enum type.
   Max_Noted_Enums : constant := 1024;
   Noted_Enums     : array (1 .. Max_Noted_Enums) of Node;
   Num_Noted_Enums : Natural := 0;

   procedure Note_User_Enum (B : System.Address; Ast_Ty : Node) is
      Base : Node;
      Decl : Node;
   begin
      if not Is_Enum_User_Type (Ast_Ty) then
         return;
      end if;
      Base := Get_Base_Type (Ast_Ty);
      for I in 1 .. Num_Noted_Enums loop
         if Noted_Enums (I) = Base then
            return;
         end if;
      end loop;
      if Num_Noted_Enums < Max_Noted_Enums then
         Num_Noted_Enums := Num_Noted_Enums + 1;
         Noted_Enums (Num_Noted_Enums) := Base;
      end if;
      Decl := Get_Type_Declarator (Base);
      declare
         Ename : constant String :=
           (if Decl /= Null_Node then Node_Name (Decl) else "enum");
         Nbr : constant Natural :=
           Natural (Get_Nbr_Elements (Get_Enumeration_Literal_List (Base)));
         W : Uns32 := 1;
         P : Natural := 2;
      begin
         while P < Nbr loop
            W := W + 1;
            P := P * 2;
         end loop;
         Emit_Diag
           (B,
            Sev_Note,
            "EnumBinaryEncoding",
            "enumeration type `" & Ename & "` uses binary encoding ("
            & Int_Image (Int64 (W)) & " bits, "
            & Int_Image (Int64 (Nbr)) & " literals)",
            Decl /= Null_Node,
            Node_Span (Decl));
      end;
   end Note_User_Enum;

   function Make_Bits_Type
     (B          : System.Address;
      Width      : U32;
      Is_Signed  : Boolean;
      Four_State : Boolean;
      Has_Packed : Boolean := False;
      Left       : I32 := 0;
      Right      : I32 := 0) return U32
   is
      W : constant U32 := (if Width = 0 then 1 else Width);
      Pairs : aliased I32_Array (0 .. 1) := (0 => Left, 1 => Right);
   begin
      if Has_Packed then
         return Type_Bits
           (B, W,
            (if Is_Signed then 1 else 0),
            (if Four_State then 1 else 0),
            Pairs (0)'Address, 1);
      else
         return Type_Bits
           (B, W,
            (if Is_Signed then 1 else 0),
            (if Four_State then 1 else 0),
            System.Null_Address, 0);
      end if;
   end Make_Bits_Type;

   function Emit_Type
     (B      : System.Address;
      Typ    : Type_Acc;
      Ast_Ty : Node;
      Span   : Sc_Span) return U32
   is
   begin
      if Typ = null then
         return Make_Bits_Type (B, 1, False, True);
      end if;

      case Typ.Kind is
         when Type_Bit =>
            return Make_Bits_Type (B, 1, False, False);

         when Type_Logic =>
            return Make_Bits_Type (B, 1, False, True);

         when Type_Discrete =>
            Note_User_Enum (B, Ast_Ty);
            declare
               W : constant U32 := (if Typ.W = 0 then 1 else U32 (Typ.W));
            begin
               return Make_Bits_Type (B, W, Typ.Drange.Is_Signed, False);
            end;

         when Type_Vector =>
            declare
               W   : constant U32 :=
                 (if Typ.Abound.Len = 0 then 1 else U32 (Typ.Abound.Len));
               Sgn : constant Boolean := Is_Signed_Vector_Ast (Ast_Ty);
               Fs  : constant Boolean := Typ.Arr_El.Kind = Type_Logic;
            begin
               return Make_Bits_Type
                 (B, W, Sgn, Fs,
                  Has_Packed => Typ.Abound.Len > 0,
                  Left       => I32 (Typ.Abound.Left),
                  Right      => I32 (Typ.Abound.Right));
            end;

         when Type_Slice =>
            declare
               W   : constant U32 :=
                 (if Typ.Slice_Len = 0 then 1 else U32 (Typ.Slice_Len));
               Sgn : constant Boolean := Is_Signed_Vector_Ast (Ast_Ty);
               Fs  : constant Boolean := Typ.Slice_El.Kind = Type_Logic;
            begin
               return Make_Bits_Type (B, W, Sgn, Fs);
            end;

         when Type_Array =>
            declare
               Base_Ast : constant Node :=
                 (if Ast_Ty /= Null_Node then Get_Base_Type (Ast_Ty) else Null_Node);
               El_Ast   : constant Node :=
                 (if Base_Ast /= Null_Node
                    and then Get_Kind (Base_Ast) = Iir_Kind_Array_Type_Definition
                  then Get_Element_Subtype (Base_Ast)
                  else Null_Node);
               El_Ty    : constant U32 := Emit_Type (B, Typ.Arr_El, El_Ast, Span);
            begin
               if Typ.Abound.Len = 0 then
                  return El_Ty;
               end if;
               return Type_Array
                 (B, El_Ty, I32 (Typ.Abound.Left), I32 (Typ.Abound.Right));
            end;

         when Type_Record =>
            declare
               Base_Ast : constant Node :=
                 (if Ast_Ty /= Null_Node then Get_Base_Type (Ast_Ty) else Null_Node);
               Els : constant Iir_Flist :=
                 (if Base_Ast /= Null_Node
                    and then Get_Kind (Base_Ast) = Iir_Kind_Record_Type_Definition
                  then Get_Elements_Declaration_List (Base_Ast)
                  else Null_Iir_Flist);
               Handle : constant U32 := Type_Struct_Begin (B);
            begin
               for I in Typ.Rec.E'Range loop
                  declare
                     El_Node : constant Node :=
                       (if Els /= Null_Iir_Flist then
                           Get_Nth_Element (Els, Natural (I - 1))
                        else Null_Node);
                     Fname   : aliased constant String :=
                       (if El_Node /= Null_Node then Node_Name (El_Node)
                        else "f" & Int_Image (Int64 (I)));
                     El_Ast  : constant Node :=
                       (if El_Node /= Null_Node then Get_Type (El_Node)
                        else Null_Node);
                     Fty     : constant U32 :=
                       Emit_Type (B, Typ.Rec.E (I).Typ, El_Ast, Span);
                  begin
                     Type_Struct_Field
                       (B, Handle, Str_Addr (Fname), U32 (Fname'Length), Fty);
                  end;
               end loop;
               return Type_Struct_End (B, Handle);
            end;

         when Type_Float =>
            declare
               U : constant U32 := Emit_Construct (B, "type", "floating type", Span);
               pragma Unreferenced (U);
            begin
               return Make_Bits_Type (B, 32, True, False);
            end;

         when Type_Access =>
            declare
               U : constant U32 := Emit_Construct (B, "type", "access type", Span);
               pragma Unreferenced (U);
            begin
               return Make_Bits_Type (B, 32, False, False);
            end;

         when Type_File =>
            declare
               U : constant U32 := Emit_Construct (B, "type", "file type", Span);
               pragma Unreferenced (U);
            begin
               return Make_Bits_Type (B, 32, False, False);
            end;

         when Type_Protected =>
            declare
               U : constant U32 := Emit_Construct (B, "type", "protected type", Span);
               pragma Unreferenced (U);
            begin
               return Make_Bits_Type (B, 32, False, False);
            end;

         when others =>
            return Make_Bits_Type (B, 1, False, True);
      end case;
   end Emit_Type;

   ---------------------------------------------------------------------------
   --  Elaborated static value (Memtyp) -> exchange Expr::Const / Pattern
   ---------------------------------------------------------------------------

   --  Convert 9-valued std_ulogic position (0..8) to (val_bit, x_bit, z_bit).
   procedure Logic_Pos_To_Bits
     (Pos : Ghdl_U8; V : out Natural; X : out Natural; Z : out Natural) is
   begin
      case Pos is
         when Vhdl.Ieee.Std_Logic_1164.Std_Logic_0_Pos
           | Vhdl.Ieee.Std_Logic_1164.Std_Logic_L_Pos =>
            V := 0; X := 0; Z := 0;
         when Vhdl.Ieee.Std_Logic_1164.Std_Logic_1_Pos
           | Vhdl.Ieee.Std_Logic_1164.Std_Logic_H_Pos =>
            V := 1; X := 0; Z := 0;
         when Vhdl.Ieee.Std_Logic_1164.Std_Logic_Z_Pos =>
            V := 0; X := 0; Z := 1;
         when others =>
            --  'U', 'X', 'W', '-' -> x
            V := 0; X := 1; Z := 0;
      end case;
   end Logic_Pos_To_Bits;

   --  Build canonical lowercase hex string (no leading zeros, "0" for zero)
   --  from an array of bits (LSB at index 0, MSB at index Width - 1).
   type Bit_Vec is array (Natural range <>) of Natural;

   function Bits_To_Hex (Bits : Bit_Vec) return String is
      W : constant Natural := Bits'Length;
   begin
      if W = 0 then
         return "0";
      end if;
      declare
         N_Nib : constant Natural := (W + 3) / 4;
         Buf   : String (1 .. N_Nib);
         First : Natural := N_Nib;
      begin
         for Nib in 0 .. N_Nib - 1 loop
            declare
               Val : Natural := 0;
               B0  : constant Natural := Nib * 4;
            begin
               for K in 0 .. 3 loop
                  if B0 + K < W and then Bits (Bits'First + B0 + K) /= 0 then
                     Val := Val + 2**K;
                  end if;
               end loop;
               Buf (N_Nib - Nib) := Hex_Digits (Val);
               if Val /= 0 and then (N_Nib - Nib) < First then
                  First := N_Nib - Nib;
               end if;
            end;
         end loop;
         return Buf (First .. N_Nib);
      end;
   end Bits_To_Hex;

   function Emit_Const_From_Bits
     (B    : System.Address;
      V    : Bit_Vec;
      X    : Bit_Vec;
      Z    : Bit_Vec;
      Ty   : U32;
      Span : Sc_Span) return U32
   is
      Vs : aliased constant String := Bits_To_Hex (V);
      Xs : aliased constant String := Bits_To_Hex (X);
      Zs : aliased constant String := Bits_To_Hex (Z);
   begin
      return Expr_Const
        (B,
         Str_Addr (Vs), U32 (Vs'Length),
         Str_Addr (Xs), U32 (Xs'Length),
         Str_Addr (Zs), U32 (Zs'Length),
         Ty, Span);
   end Emit_Const_From_Bits;

   function Emit_Memtyp_Const
     (B      : System.Address;
      Mt     : Memtyp;
      Ast_Ty : Node;
      Ty_Idx : U32;
      Span   : Sc_Span) return U32
   is
      Typ : constant Type_Acc := Mt.Typ;
   begin
      if Typ = null or else Mt.Mem = null then
         return Expr_Const_U64 (B, 0, Ty_Idx, Span);
      end if;

      case Typ.Kind is
         when Type_Bit =>
            declare
               Val : constant Ghdl_U8 := Read_U8 (Mt.Mem);
            begin
               return Expr_Const_U64 (B, (if Val /= 0 then 1 else 0), Ty_Idx, Span);
            end;

         when Type_Logic =>
            declare
               Pos : constant Ghdl_U8 := Read_U8 (Mt.Mem);
               Vb, Xb, Zb : Natural;
               V : Bit_Vec (0 .. 0);
               X : Bit_Vec (0 .. 0);
               Z : Bit_Vec (0 .. 0);
            begin
               Logic_Pos_To_Bits (Pos, Vb, Xb, Zb);
               V (0) := Vb; X (0) := Xb; Z (0) := Zb;
               return Emit_Const_From_Bits (B, V, X, Z, Ty_Idx, Span);
            end;

         when Type_Discrete =>
            declare
               Val : constant Int64 := Read_Discrete (Mt);
               W   : constant Natural := Natural (Type_Width (B, Ty_Idx));
               V   : Bit_Vec (0 .. W - 1) := (others => 0);
               X   : Bit_Vec (0 .. W - 1) := (others => 0);
               Z   : Bit_Vec (0 .. W - 1) := (others => 0);
               Uv  : Unsigned_64;
               function To_U64 is new Ada.Unchecked_Conversion (Int64, Unsigned_64);
            begin
               Uv := To_U64 (Val);
               for I in 0 .. W - 1 loop
                  if I < 64 then
                     V (I) := Natural (Shift_Right (Uv, I) and 1);
                  elsif Val < 0 then
                     V (I) := 1;
                  end if;
               end loop;
               return Emit_Const_From_Bits (B, V, X, Z, Ty_Idx, Span);
            end;

         when Type_Vector =>
            declare
               Len : constant Natural := Natural (Typ.Abound.Len);
               El_Sz : constant Size_Type := Typ.Arr_El.Sz;
            begin
               if Len = 0 then
                  return Expr_Const_U64 (B, 0, Ty_Idx, Span);
               end if;
               declare
                  V : Bit_Vec (0 .. Len - 1) := (others => 0);
                  X : Bit_Vec (0 .. Len - 1) := (others => 0);
                  Z : Bit_Vec (0 .. Len - 1) := (others => 0);
               begin
                  --  In GHDL memory, element 0 is Left (MSB), element Len-1 is Right (LSB).
                  for I in 0 .. Len - 1 loop
                     declare
                        Bit_Pos : constant Natural := Len - 1 - I;
                        Raw     : constant Ghdl_U8 :=
                          Read_U8 (Mt.Mem + Size_Type (I) * El_Sz);
                        Vb, Xb, Zb : Natural;
                     begin
                        if Typ.Arr_El.Kind = Type_Logic then
                           Logic_Pos_To_Bits (Raw, Vb, Xb, Zb);
                           V (Bit_Pos) := Vb;
                           X (Bit_Pos) := Xb;
                           Z (Bit_Pos) := Zb;
                        else
                           V (Bit_Pos) := (if Raw /= 0 then 1 else 0);
                        end if;
                     end;
                  end loop;
                  return Emit_Const_From_Bits (B, V, X, Z, Ty_Idx, Span);
               end;
            end;

         when Type_Array =>
            declare
               Len   : constant Natural := Natural (Typ.Abound.Len);
               El_Sz : constant Size_Type := Typ.Arr_El.Sz;
               Base_Ast : constant Node :=
                 (if Ast_Ty /= Null_Node then Get_Base_Type (Ast_Ty) else Null_Node);
               El_Ast : constant Node :=
                 (if Base_Ast /= Null_Node
                    and then Get_Kind (Base_Ast) = Iir_Kind_Array_Type_Definition
                  then Get_Element_Subtype (Base_Ast)
                  else Null_Node);
               El_Ty  : constant U32 := Emit_Type (B, Typ.Arr_El, El_Ast, Span);
            begin
               if Len = 0 then
                  return Expr_Const_U64 (B, 0, Ty_Idx, Span);
               end if;
               declare
                  Items : aliased U32_Array (0 .. Len - 1);
               begin
                  for I in 0 .. Len - 1 loop
                     Items (I) := Emit_Memtyp_Const
                       (B,
                        (Typ => Typ.Arr_El, Mem => Mt.Mem + Size_Type (I) * El_Sz),
                        El_Ast, El_Ty, Span);
                  end loop;
                  return Expr_Pattern (B, Items (0)'Address, U32 (Len), Ty_Idx, Span);
               end;
            end;

         when Type_Record =>
            declare
               N_F : constant Natural := Natural (Typ.Rec.Len);
               Base_Ast : constant Node :=
                 (if Ast_Ty /= Null_Node then Get_Base_Type (Ast_Ty) else Null_Node);
               Els : constant Iir_Flist :=
                 (if Base_Ast /= Null_Node
                    and then Get_Kind (Base_Ast) = Iir_Kind_Record_Type_Definition
                  then Get_Elements_Declaration_List (Base_Ast)
                  else Null_Iir_Flist);
               Items : aliased U32_Array (0 .. Natural'Max (1, N_F) - 1);
            begin
               for I in 1 .. N_F loop
                  declare
                     El_Node : constant Node :=
                       (if Els /= Null_Iir_Flist then
                           Get_Nth_Element (Els, I - 1)
                        else Null_Node);
                     El_Ast : constant Node :=
                       (if El_Node /= Null_Node then Get_Type (El_Node) else Null_Node);
                     F_Typ  : constant Type_Acc := Typ.Rec.E (Iir_Index32 (I)).Typ;
                     F_Off  : constant Size_Type :=
                       Typ.Rec.E (Iir_Index32 (I)).Offs.Mem_Off;
                     F_Ty   : constant U32 := Emit_Type (B, F_Typ, El_Ast, Span);
                  begin
                     Items (I - 1) := Emit_Memtyp_Const
                       (B, (Typ => F_Typ, Mem => Mt.Mem + F_Off), El_Ast, F_Ty, Span);
                  end;
               end loop;
               return Expr_Pattern (B, Items (0)'Address, U32 (N_F), Ty_Idx, Span);
            end;

         when others =>
            return Expr_Const_U64 (B, 0, Ty_Idx, Span);
      end case;
   end Emit_Memtyp_Const;

   --  Format a generic Valtyp as a canonical string for Module.params.
   function Format_Generic_Val (Vt : Valtyp; Ast_Ty : Node) return String is
      Mt : constant Memtyp := Get_Memtyp (Vt);
   begin
      if Mt.Typ = null or else Mt.Mem = null then
         return "?";
      end if;
      case Mt.Typ.Kind is
         when Type_Bit =>
            if Ast_Ty /= Null_Node
              and then Get_Base_Type (Ast_Ty) = Vhdl.Std_Package.Boolean_Type_Definition
            then
               return (if Read_U8 (Mt.Mem) /= 0 then "true" else "false");
            end if;
            return (if Read_U8 (Mt.Mem) /= 0 then "'1'" else "'0'");
         when Type_Discrete =>
            if Ast_Ty /= Null_Node
              and then Get_Kind (Get_Base_Type (Ast_Ty)) =
                         Iir_Kind_Enumeration_Type_Definition
            then
               declare
                  Idx : constant Natural := Natural (Read_Discrete (Mt));
                  Lits : constant Iir_Flist :=
                    Get_Enumeration_Literal_List (Get_Base_Type (Ast_Ty));
               begin
                  if Idx < Get_Nbr_Elements (Lits) then
                     return Node_Name (Get_Nth_Element (Lits, Idx));
                  end if;
               end;
            end if;
            return Int_Image (Read_Discrete (Mt));
         when Type_Logic =>
            declare
               Pos : constant Ghdl_U8 := Read_U8 (Mt.Mem);
               Chars : constant String (1 .. 9) := "UX01ZWLH-";
            begin
               if Pos <= 8 then
                  return "'" & Chars (Natural (Pos) + 1) & "'";
               end if;
               return "'X'";
            end;
         when Type_Vector =>
            declare
               Len : constant Natural := Natural (Mt.Typ.Abound.Len);
               Res : String (1 .. Len);
               Chars : constant String (1 .. 9) := "UX01ZWLH-";
            begin
               for I in 0 .. Len - 1 loop
                  declare
                     Raw : constant Ghdl_U8 :=
                       Read_U8 (Mt.Mem + Size_Type (I) * Mt.Typ.Arr_El.Sz);
                  begin
                     if Mt.Typ.Arr_El.Kind = Type_Logic then
                        Res (I + 1) :=
                          (if Raw <= 8 then Chars (Natural (Raw) + 1) else 'X');
                     else
                        Res (I + 1) := (if Raw /= 0 then '1' else '0');
                     end if;
                  end;
               end loop;
               return '"' & Res & '"';
            end;
         when Type_Array =>
            if Ast_Ty /= Null_Node
              and then Get_Base_Type (Ast_Ty) = Vhdl.Std_Package.String_Type_Definition
            then
               return '"' & Value_To_String (Vt) & '"';
            end if;
            return "<array>";
         when others =>
            return "<value>";
      end case;
   end Format_Generic_Val;

   ---------------------------------------------------------------------------
   --  Module elaboration context & tables
   ---------------------------------------------------------------------------

   --  Module deduplication cache (post-order emission).
   Max_Modules : constant := 2048;
   type Emitted_Module is record
      Entity   : Node := Null_Node;
      Arch     : Node := Null_Node;
      Config   : Node := Null_Node;
      Syn_Inst : Synth_Instance_Acc := null;
      Mod_Idx  : U32 := No_Idx;
   end record;

   Emitted_Mods : array (1 .. Max_Modules) of Emitted_Module;
   Num_Modules  : Natural := 0;

   function Same_Module_Shape
     (M : Emitted_Module; Entity, Arch, Config : Node; Inst : Synth_Instance_Acc)
      return Boolean
   is
      Inter : Node;
   begin
      if M.Entity /= Entity or else M.Arch /= Arch or else M.Config /= Config then
         return False;
      end if;
      Inter := Get_Generic_Chain (Entity);
      while Inter /= Null_Node loop
         if Get_Kind (Inter) = Iir_Kind_Interface_Constant_Declaration then
            if not Is_Equal (Get_Value (M.Syn_Inst, Inter), Get_Value (Inst, Inter)) then
               return False;
            end if;
         end if;
         Inter := Get_Chain (Inter);
      end loop;
      Inter := Get_Port_Chain (Entity);
      while Inter /= Null_Node loop
         if not Is_Fully_Constrained_Type (Get_Type (Inter)) then
            if not Are_Types_Equal
              (Get_Value (M.Syn_Inst, Inter).Typ, Get_Value (Inst, Inter).Typ)
            then
               return False;
            end if;
         end if;
         Inter := Get_Chain (Inter);
      end loop;
      return True;
   end Same_Module_Shape;

   --  Per-module signal map (keyed by GHDL's globally unique Signal_Index_Type).
   Max_Sig_Map : constant := 16384;
   type Sig_Map_Entry is record
      Sig_Id  : Signal_Index_Type := No_Signal_Index;
      Var_Idx : U32 := No_Idx;
      Ty_Idx  : U32 := No_Idx;
      Val_Typ : Type_Acc := null;
      Ast_Ty  : Node := Null_Node;
   end record;

   --  Lexical variable stack (process variables, for-loop iterators, subprogram vars).
   Max_Locals : constant := 4096;
   type Local_Entry is record
      Decl      : Node := Null_Node;
      Var_Idx   : U32 := No_Idx;
      Ty_Idx    : U32 := No_Idx;
      Val_Typ   : Type_Acc := null;
      Ast_Ty    : Node := Null_Node;
      Has_Const : Boolean := False;
      Const_Val : Int64 := 0;
      Last_Expr : Node := Null_Node;
   end record;

   --  Monomorphized subroutine cache per module.
   Max_Subs : constant := 1024;
   Max_Sub_Args : constant := 32;
   type Type_Acc_Arr is array (1 .. Max_Sub_Args) of Type_Acc;
   type Bool_Arr is array (1 .. Max_Sub_Args) of Boolean;
   type Int64_Arr is array (1 .. Max_Sub_Args) of Int64;
   type Sub_Entry is record
      Imp           : Node := Null_Node;
      Num_Args      : Natural := 0;
      Arg_Typs      : Type_Acc_Arr := (others => null);
      Arg_Has_Const : Bool_Arr := (others => False);
      Arg_Consts    : Int64_Arr := (others => 0);
      Formal_Tys    : U32_Array (0 .. Max_Sub_Args - 1) := (others => No_Idx);
      Formal_Dirs   : Int_Array (0 .. Max_Sub_Args - 1) := (others => Dir_In);
      Ret_Typ       : Type_Acc := null;
      Sub_Idx       : U32 := No_Idx;
      Ret_Ty        : U32 := No_Idx;
   end record;

   type Sig_Map_Arr is array (1 .. Max_Sig_Map) of Sig_Map_Entry;
   type Local_Arr is array (1 .. Max_Locals) of Local_Entry;
   type Sub_Arr is array (1 .. Max_Subs) of Sub_Entry;

   type Mod_Ctx is record
      B           : System.Address := System.Null_Address;
      Entity      : Node := Null_Node;
      Arch        : Node := Null_Node;
      Root_Inst   : Synth_Instance_Acc := null;
      Sigs        : Sig_Map_Arr;
      Num_Sigs    : Natural := 0;
      Locals      : Local_Arr;
      Num_Locals  : Natural := 0;
      Subs        : Sub_Arr;
      Num_Subs    : Natural := 0;
      Proc_Seq    : Natural := 0;
      Tmp_Seq     : Natural := 0;
      Sub_Seq     : Natural := 0;
      In_Sub      : Boolean := False;
      Cur_Ret_Var : U32 := No_Idx;
      Cur_Ret_Typ : Type_Acc := null;
      Cur_Ret_Ast : Node := Null_Node;
      Cur_Ret_Ty  : U32 := No_Idx;
   end record;

   type Mod_Ctx_Acc is access Mod_Ctx;

   procedure Register_Sig
     (Cx      : Mod_Ctx_Acc;
      Sig_Id  : Signal_Index_Type;
      Var_Idx : U32;
      Ty_Idx  : U32;
      Val_Typ : Type_Acc;
      Ast_Ty  : Node) is
   begin
      if Cx.Num_Sigs < Max_Sig_Map then
         Cx.Num_Sigs := Cx.Num_Sigs + 1;
         Cx.Sigs (Cx.Num_Sigs) :=
           (Sig_Id => Sig_Id, Var_Idx => Var_Idx, Ty_Idx => Ty_Idx,
            Val_Typ => Val_Typ, Ast_Ty => Ast_Ty);
      end if;
   end Register_Sig;

   function Find_Sig (Cx : Mod_Ctx_Acc; Sig_Id : Signal_Index_Type) return Natural is
   begin
      for I in 1 .. Cx.Num_Sigs loop
         if Cx.Sigs (I).Sig_Id = Sig_Id then
            return I;
         end if;
      end loop;
      return 0;
   end Find_Sig;

   procedure Push_Local
     (Cx        : Mod_Ctx_Acc;
      Decl      : Node;
      Var_Idx   : U32;
      Ty_Idx    : U32;
      Val_Typ   : Type_Acc;
      Ast_Ty    : Node;
      Has_Const : Boolean := False;
      Const_Val : Int64 := 0) is
   begin
      if Cx.Num_Locals < Max_Locals then
         Cx.Num_Locals := Cx.Num_Locals + 1;
         Cx.Locals (Cx.Num_Locals) :=
           (Decl => Decl, Var_Idx => Var_Idx, Ty_Idx => Ty_Idx,
            Val_Typ => Val_Typ, Ast_Ty => Ast_Ty,
            Has_Const => Has_Const, Const_Val => Const_Val,
            Last_Expr => Null_Node);
      end if;
   end Push_Local;

   function Find_Local (Cx : Mod_Ctx_Acc; Decl : Node) return Natural is
   begin
      for I in reverse 1 .. Cx.Num_Locals loop
         if Cx.Locals (I).Decl = Decl then
            return I;
         end if;
      end loop;
      return 0;
   end Find_Local;

   ---------------------------------------------------------------------------
   --  Forward declarations for recursive walker
   ---------------------------------------------------------------------------

   function Emit_Module
     (B : System.Address; Entity, Arch, Config : Node; Inst : Synth_Instance_Acc;
      Depth, Max_Depth : Natural) return U32;

   function Emit_Expr
     (Cx       : Mod_Ctx_Acc;
      Syn_Inst : Synth_Instance_Acc;
      E        : Node;
      Exp_Typ  : Type_Acc := null;
      Exp_Ast  : Node := Null_Node) return U32;

   function Emit_Stmt
     (Cx       : Mod_Ctx_Acc;
      Syn_Inst : Synth_Instance_Acc;
      S        : Node) return U32;

   function Emit_Stmt_Chain
     (Cx       : Mod_Ctx_Acc;
      Syn_Inst : Synth_Instance_Acc;
      First    : Node;
      Span     : Sc_Span) return U32;

   function Resolve_Expr_Type
     (Cx       : Mod_Ctx_Acc;
      Syn_Inst : Synth_Instance_Acc;
      E        : Node) return Type_Acc;

   procedure Eval_Static_Int
     (Cx       : Mod_Ctx_Acc;
      Syn_Inst : Synth_Instance_Acc;
      E        : Node;
      Ok       : out Boolean;
      Val      : out Int64);

   ---------------------------------------------------------------------------
   --  Type & width coercion helpers
   ---------------------------------------------------------------------------

   function Coerce_Expr
     (B      : System.Address;
      E_Idx  : U32;
      Dst_Ty : U32;
      Span   : Sc_Span) return U32
   is
      Src_Ty : constant U32 := Expr_Type (B, E_Idx);
      Src_W  : U32;
      Dst_W  : U32;
   begin
      if Src_Ty = Dst_Ty then
         return E_Idx;
      end if;
      Src_W := Type_Width (B, Src_Ty);
      Dst_W := Type_Width (B, Dst_Ty);
      if Src_W = Dst_W then
         return Expr_Conv (B, Conv_Keep, E_Idx, Dst_Ty, Span);
      else
         return Expr_Conv (B, Conv_Resize, E_Idx, Dst_Ty, Span);
      end if;
   end Coerce_Expr;

   function Make_Bool_Ty (B : System.Address) return U32 is
   begin
      return Make_Bits_Type (B, 1, False, False);
   end Make_Bool_Ty;

   function Make_Logic_Ty (B : System.Address) return U32 is
   begin
      return Make_Bits_Type (B, 1, False, True);
   end Make_Logic_Ty;

   --  Get elaborated Type_Acc for an AST subtype/type node in Syn_Inst.
   function Get_Ast_Type_Acc
     (Syn_Inst : Synth_Instance_Acc; Ast_Ty : Node) return Type_Acc
   is
      T : Type_Acc := null;
   begin
      if Ast_Ty = Null_Node then
         return null;
      end if;
      begin
         T := Get_Subtype_Object (Syn_Inst, Ast_Ty);
      exception
         when others =>
            T := null;
      end;
      if T /= null then
         return T;
      end if;
      declare
         Base : constant Node := Get_Base_Type (Ast_Ty);
      begin
         if Base = Vhdl.Std_Package.Boolean_Type_Definition
           or else Base = Vhdl.Std_Package.Bit_Type_Definition
         then
            return Bit_Type;
         elsif Base = Vhdl.Ieee.Std_Logic_1164.Std_Ulogic_Type then
            return Logic_Type;
         elsif Base = Vhdl.Std_Package.Integer_Type_Definition
           or else Base = Vhdl.Std_Package.Universal_Integer_Type_Definition
         then
            return Get_Subtype_Object
              (Root_Instance, Vhdl.Std_Package.Integer_Subtype_Definition);
         end if;
         if Is_Fully_Constrained_Type (Ast_Ty) then
            return Elab.Vhdl_Types.Synth_Subtype_Indication (Syn_Inst, Ast_Ty);
         end if;
         return Get_Subtype_Object (Syn_Inst, Base);
      end;
   exception
      when others =>
         return null;
   end Get_Ast_Type_Acc;

   function Resolve_Local_Type
     (Cx       : Mod_Ctx_Acc;
      Syn_Inst : Synth_Instance_Acc;
      Ast_Ty   : Node) return Type_Acc
   is
      T : Type_Acc := Get_Ast_Type_Acc (Syn_Inst, Ast_Ty);
   begin
      if T /= null and then Is_Bounded_Type (T) then
         return T;
      end if;
      if Ast_Ty /= Null_Node
        and then Get_Kind (Ast_Ty) = Iir_Kind_Array_Subtype_Definition
      then
         declare
            Idx_List : constant Iir_Flist := Get_Index_Constraint_List (Ast_Ty);
            Idx_N    : Node;
            Rng      : Node;
            L_Ok, R_Ok : Boolean := False;
            Lv, Rv     : Int64 := 0;
            Dir        : Direction_Type := Dir_Downto;
         begin
            if Idx_List /= Null_Iir_Flist and then Get_Nbr_Elements (Idx_List) = 1 then
               Idx_N := Get_Nth_Element (Idx_List, 0);
               if Get_Kind (Idx_N) in Iir_Kind_Integer_Subtype_Definition
                                    | Iir_Kind_Enumeration_Subtype_Definition
               then
                  Rng := Get_Range_Constraint (Idx_N);
               else
                  Rng := Idx_N;
               end if;
               if Rng /= Null_Node and then Get_Kind (Rng) = Iir_Kind_Range_Expression then
                  Dir := Get_Direction (Rng);
                  Eval_Static_Int (Cx, Syn_Inst, Get_Left_Limit (Rng), L_Ok, Lv);
                  Eval_Static_Int (Cx, Syn_Inst, Get_Right_Limit (Rng), R_Ok, Rv);
                  if L_Ok and then R_Ok then
                     declare
                        Len : constant Int64 :=
                          (if Dir = Dir_To then Rv - Lv + 1 else Lv - Rv + 1);
                        Bnd : constant Bound_Type :=
                          (Dir   => Dir,
                           Left  => Int32 (Lv),
                           Right => Int32 (Rv),
                           Len   => Uns32 (Int64'Max (0, Len)));
                        El_Ast : constant Node := Get_Element_Subtype (Ast_Ty);
                        El_T   : constant Type_Acc := Resolve_Local_Type (Cx, Syn_Inst, El_Ast);
                     begin
                        if El_T /= null and then El_T.Kind in Type_Bit | Type_Logic then
                           return Create_Vector_Type (Bnd, True, El_T);
                        elsif El_T /= null then
                           return Create_Array_Type (Bnd, True, True, El_T);
                        end if;
                     end;
                  end if;
               end if;
            end if;
         end;
      end if;
      return T;
   end Resolve_Local_Type;

   function Resolve_Name_Obj_Type
     (Cx       : Mod_Ctx_Acc;
      Syn_Inst : Synth_Instance_Acc;
      N        : Node) return Type_Acc
   is
      Loc_Idx : Natural;
      Vt      : Valtyp;
   begin
      Loc_Idx := Find_Local (Cx, N);
      if Loc_Idx /= 0 and then Cx.Locals (Loc_Idx).Val_Typ /= null then
         return Cx.Locals (Loc_Idx).Val_Typ;
      end if;
      case Get_Kind (N) is
         when Iir_Kind_Signal_Declaration
           | Iir_Kind_Interface_Signal_Declaration
           | Iir_Kind_Constant_Declaration
           | Iir_Kind_Interface_Constant_Declaration
           | Iir_Kind_Variable_Declaration
           | Iir_Kind_Interface_Variable_Declaration
           | Iir_Kind_Iterator_Declaration
           | Iir_Kind_Object_Alias_Declaration =>
            Vt := Get_Value (Syn_Inst, N);
            if Vt /= No_Valtyp and then Vt.Typ /= null then
               return Vt.Typ;
            end if;
         when others =>
            null;
      end case;
      return Get_Ast_Type_Acc (Syn_Inst, Get_Type (N));
   exception
      when others =>
         return Get_Ast_Type_Acc (Syn_Inst, Get_Type (N));
   end Resolve_Name_Obj_Type;

   function Resolve_Expr_Type
     (Cx       : Mod_Ctx_Acc;
      Syn_Inst : Synth_Instance_Acc;
      E        : Node) return Type_Acc
   is
      T : Type_Acc;
   begin
      if E = Null_Node then
         return null;
      end if;
      case Get_Kind (E) is
         when Iir_Kind_Simple_Name
           | Iir_Kind_Selected_Name =>
            declare
               Ent : constant Node := Get_Named_Entity (E);
            begin
               if Ent /= Null_Node then
                  T := Resolve_Name_Obj_Type (Cx, Syn_Inst, Ent);
                  if T /= null then
                     return T;
                  end if;
               end if;
            end;
         when Iir_Kind_Indexed_Name =>
            declare
               Pfx_T : constant Type_Acc :=
                 Resolve_Expr_Type (Cx, Syn_Inst, Get_Prefix (E));
               Idxs  : constant Iir_Flist := Get_Index_List (E);
               Cur   : Type_Acc := Pfx_T;
            begin
               if Cur /= null then
                  for I in 0 .. Get_Nbr_Elements (Idxs) - 1 loop
                     if Cur /= null
                       and then Cur.Kind in Type_Vector | Type_Array
                     then
                        Cur := Cur.Arr_El;
                     end if;
                  end loop;
                  if Cur /= null then
                     return Cur;
                  end if;
               end if;
            end;
         when Iir_Kind_Selected_Element =>
            declare
               Pfx_T : constant Type_Acc :=
                 Resolve_Expr_Type (Cx, Syn_Inst, Get_Prefix (E));
               El    : constant Node := Get_Named_Entity (E);
               Pos   : constant Iir_Index32 :=
                 Iir_Index32 (Get_Element_Position (El)) + 1;
            begin
               if Pfx_T /= null and then Pfx_T.Kind = Type_Record
                 and then Pos <= Pfx_T.Rec.Len
               then
                  return Pfx_T.Rec.E (Pos).Typ;
               end if;
            end;
         when Iir_Kind_Slice_Name =>
            declare
               Pfx_T : constant Type_Acc :=
                 Resolve_Expr_Type (Cx, Syn_Inst, Get_Prefix (E));
               Rng   : constant Node := Get_Suffix (E);
               Drng  : Discrete_Range_Type;
               Bnd   : Bound_Type;
            begin
               if Pfx_T /= null and then Pfx_T.Kind in Type_Vector | Type_Array then
                  if Get_Kind (Rng) = Iir_Kind_Range_Expression then
                     declare
                        L_Ok, R_Ok : Boolean;
                        Lv, Rv : Int64;
                     begin
                        Eval_Static_Int (Cx, Syn_Inst, Get_Left_Limit (Rng), L_Ok, Lv);
                        Eval_Static_Int (Cx, Syn_Inst, Get_Right_Limit (Rng), R_Ok, Rv);
                        if L_Ok and then R_Ok then
                           Drng := Build_Discrete_Range_Type
                             (Lv, Rv, Get_Direction (Rng));
                           Bnd := Elab.Vhdl_Types.Synth_Bounds_From_Range (Drng);
                           if Pfx_T.Kind = Type_Vector then
                              return Create_Vector_Type (Bnd, True, Pfx_T.Arr_El);
                           else
                              return Create_Array_Type (Bnd, True, True, Pfx_T.Arr_El);
                           end if;
                        end if;
                     end;
                  else
                     Elab.Vhdl_Types.Synth_Discrete_Range (Syn_Inst, Rng, Drng);
                     Bnd := Elab.Vhdl_Types.Synth_Bounds_From_Range (Drng);
                     if Pfx_T.Kind = Type_Vector then
                        return Create_Vector_Type (Bnd, True, Pfx_T.Arr_El);
                     else
                        return Create_Array_Type (Bnd, True, True, Pfx_T.Arr_El);
                     end if;
                  end if;
               end if;
            exception
               when others =>
                  null;
            end;
         when Iir_Kind_Parenthesis_Expression =>
            return Resolve_Expr_Type (Cx, Syn_Inst, Get_Expression (E));
         when Iir_Kind_Qualified_Expression =>
            T := Get_Ast_Type_Acc (Syn_Inst, Get_Type (E));
            if T /= null and then Is_Bounded_Type (T) then
               return T;
            end if;
            return Resolve_Expr_Type (Cx, Syn_Inst, Get_Expression (E));
         when Iir_Kind_Type_Conversion =>
            T := Get_Ast_Type_Acc (Syn_Inst, Get_Type (E));
            if T /= null and then Is_Bounded_Type (T) then
               return T;
            end if;
            return Resolve_Expr_Type (Cx, Syn_Inst, Get_Expression (E));
         when Iir_Kind_String_Literal8 =>
            declare
               Len : constant Uns32 := Uns32 (Get_String_Length (E));
               Bnd : constant Bound_Type :=
                 (Dir => Dir_To, Left => 1, Right => Int32 (Len), Len => Len);
               El_T : Type_Acc := Logic_Type;
               Base_Ty : constant Node := Get_Base_Type (Get_Type (E));
            begin
               if Base_Ty = Vhdl.Std_Package.Bit_Vector_Type_Definition then
                  El_T := Bit_Type;
               end if;
               return Create_Vector_Type (Bnd, True, El_T);
            end;
         when others =>
            null;
      end case;

      return Get_Ast_Type_Acc (Syn_Inst, Get_Type (E));
   exception
      when others =>
         return null;
   end Resolve_Expr_Type;

   ---------------------------------------------------------------------------
   --  Static integer evaluator (for bounds, slices, resize, to_unsigned, loops)
   ---------------------------------------------------------------------------

   procedure Eval_Static_Int
     (Cx       : Mod_Ctx_Acc;
      Syn_Inst : Synth_Instance_Acc;
      E        : Node;
      Ok       : out Boolean;
      Val      : out Int64)
   is
      L_Ok, R_Ok : Boolean;
      Lv, Rv     : Int64;
   begin
      Ok := False;
      Val := 0;
      if E = Null_Node then
         return;
      end if;

      case Get_Kind (E) is
         when Iir_Kind_Integer_Literal =>
            Ok := True;
            Val := Get_Value (E);
            return;

         when Iir_Kind_Enumeration_Literal =>
            Ok := True;
            Val := Int64 (Get_Enum_Pos (E));
            return;

         when Iir_Kind_Parenthesis_Expression
           | Iir_Kind_Qualified_Expression
           | Iir_Kind_Type_Conversion =>
            Eval_Static_Int (Cx, Syn_Inst, Get_Expression (E), Ok, Val);
            return;

         when Iir_Kind_Simple_Name
           | Iir_Kind_Selected_Name =>
            declare
               Ent : constant Node := Get_Named_Entity (E);
               Loc_I : Natural;
               Vt  : Valtyp;
            begin
               if Ent = Null_Node then
                  return;
               end if;
               if Get_Kind (Ent) = Iir_Kind_Enumeration_Literal then
                  Ok := True;
                  Val := Int64 (Get_Enum_Pos (Ent));
                  return;
               end if;
               Loc_I := Find_Local (Cx, Ent);
               if Loc_I /= 0 and then Cx.Locals (Loc_I).Has_Const then
                  Ok := True;
                  Val := Cx.Locals (Loc_I).Const_Val;
                  return;
               end if;
               if Get_Kind (Ent) in
                    Iir_Kind_Constant_Declaration
                  | Iir_Kind_Interface_Constant_Declaration
                  | Iir_Kind_Iterator_Declaration
               then
                  Vt := Get_Value (Syn_Inst, Ent);
                  if Vt /= No_Valtyp and then Is_Static (Vt.Val)
                    and then Vt.Typ.Kind in Type_All_Discrete
                  then
                     Ok := True;
                     Val := Read_Discrete (Vt);
                     return;
                  end if;
               end if;
            end;

         when Iir_Kind_Identity_Operator =>
            Eval_Static_Int (Cx, Syn_Inst, Get_Operand (E), Ok, Val);
            return;

         when Iir_Kind_Negation_Operator =>
            Eval_Static_Int (Cx, Syn_Inst, Get_Operand (E), L_Ok, Lv);
            if L_Ok then
               Ok := True;
               Val := -Lv;
            end if;
            return;

         when Iir_Kind_Absolute_Operator =>
            Eval_Static_Int (Cx, Syn_Inst, Get_Operand (E), L_Ok, Lv);
            if L_Ok then
               Ok := True;
               Val := abs Lv;
            end if;
            return;

         when Iir_Kind_Addition_Operator =>
            Eval_Static_Int (Cx, Syn_Inst, Get_Left (E), L_Ok, Lv);
            Eval_Static_Int (Cx, Syn_Inst, Get_Right (E), R_Ok, Rv);
            if L_Ok and then R_Ok then
               Ok := True;
               Val := Lv + Rv;
            end if;
            return;

         when Iir_Kind_Substraction_Operator =>
            Eval_Static_Int (Cx, Syn_Inst, Get_Left (E), L_Ok, Lv);
            Eval_Static_Int (Cx, Syn_Inst, Get_Right (E), R_Ok, Rv);
            if L_Ok and then R_Ok then
               Ok := True;
               Val := Lv - Rv;
            end if;
            return;

         when Iir_Kind_Multiplication_Operator =>
            Eval_Static_Int (Cx, Syn_Inst, Get_Left (E), L_Ok, Lv);
            Eval_Static_Int (Cx, Syn_Inst, Get_Right (E), R_Ok, Rv);
            if L_Ok and then R_Ok then
               Ok := True;
               Val := Lv * Rv;
            end if;
            return;

         when Iir_Kind_Division_Operator =>
            Eval_Static_Int (Cx, Syn_Inst, Get_Left (E), L_Ok, Lv);
            Eval_Static_Int (Cx, Syn_Inst, Get_Right (E), R_Ok, Rv);
            if L_Ok and then R_Ok and then Rv /= 0 then
               Ok := True;
               Val := Lv / Rv;
            end if;
            return;

         when Iir_Kind_Modulus_Operator =>
            Eval_Static_Int (Cx, Syn_Inst, Get_Left (E), L_Ok, Lv);
            Eval_Static_Int (Cx, Syn_Inst, Get_Right (E), R_Ok, Rv);
            if L_Ok and then R_Ok and then Rv /= 0 then
               Ok := True;
               Val := Lv mod Rv;
            end if;
            return;

         when Iir_Kind_Remainder_Operator =>
            Eval_Static_Int (Cx, Syn_Inst, Get_Left (E), L_Ok, Lv);
            Eval_Static_Int (Cx, Syn_Inst, Get_Right (E), R_Ok, Rv);
            if L_Ok and then R_Ok and then Rv /= 0 then
               Ok := True;
               Val := Lv rem Rv;
            end if;
            return;

         when Iir_Kind_Exponentiation_Operator =>
            Eval_Static_Int (Cx, Syn_Inst, Get_Left (E), L_Ok, Lv);
            Eval_Static_Int (Cx, Syn_Inst, Get_Right (E), R_Ok, Rv);
            if L_Ok and then R_Ok and then Rv >= 0 and then Rv <= 62 then
               Ok := True;
               Val := Lv ** Natural (Rv);
            end if;
            return;

         when Iir_Kind_Length_Array_Attribute
           | Iir_Kind_Left_Array_Attribute
           | Iir_Kind_Right_Array_Attribute
           | Iir_Kind_High_Array_Attribute
           | Iir_Kind_Low_Array_Attribute =>
            declare
               Pfx   : constant Node := Get_Prefix (E);
               Pfx_T : constant Type_Acc := Resolve_Expr_Type (Cx, Syn_Inst, Pfx);
               Bnd   : Bound_Type;
            begin
               if Pfx_T /= null and then Pfx_T.Kind in Type_Vector | Type_Array then
                  Bnd := Pfx_T.Abound;
               else
                  Bnd := Elab.Vhdl_Types.Synth_Array_Attribute (Syn_Inst, E);
               end if;
               Ok := True;
               case Get_Kind (E) is
                  when Iir_Kind_Length_Array_Attribute =>
                     Val := Int64 (Bnd.Len);
                  when Iir_Kind_Left_Array_Attribute =>
                     Val := Int64 (Bnd.Left);
                  when Iir_Kind_Right_Array_Attribute =>
                     Val := Int64 (Bnd.Right);
                  when Iir_Kind_High_Array_Attribute =>
                     Val := Int64 (if Bnd.Dir = Dir_To then Bnd.Right else Bnd.Left);
                  when Iir_Kind_Low_Array_Attribute =>
                     Val := Int64 (if Bnd.Dir = Dir_To then Bnd.Left else Bnd.Right);
                  when others =>
                     Ok := False;
               end case;
               return;
            end;

         when Iir_Kind_Left_Type_Attribute
           | Iir_Kind_Right_Type_Attribute
           | Iir_Kind_High_Type_Attribute
           | Iir_Kind_Low_Type_Attribute =>
            declare
               T : constant Type_Acc := Get_Ast_Type_Acc (Syn_Inst, Get_Prefix (E));
            begin
               if T /= null and then T.Kind in Type_All_Discrete then
                  Ok := True;
                  case Get_Kind (E) is
                     when Iir_Kind_Left_Type_Attribute => Val := T.Drange.Left;
                     when Iir_Kind_Right_Type_Attribute => Val := T.Drange.Right;
                     when Iir_Kind_High_Type_Attribute =>
                        Val := (if T.Drange.Dir = Dir_To then T.Drange.Right
                                else T.Drange.Left);
                     when Iir_Kind_Low_Type_Attribute =>
                        Val := (if T.Drange.Dir = Dir_To then T.Drange.Left
                                else T.Drange.Right);
                     when others => Ok := False;
                  end case;
                  return;
               end if;
            end;

         when Iir_Kind_Pos_Attribute =>
            Eval_Static_Int (Cx, Syn_Inst, Get_Parameter (E), Ok, Val);
            return;

         when Iir_Kind_Val_Attribute =>
            Eval_Static_Int (Cx, Syn_Inst, Get_Parameter (E), Ok, Val);
            return;

         when others =>
            --  Fall back to GHDL's locally static evaluator.
            if Get_Expr_Staticness (E) = Locally then
               declare
                  Res : constant Node := Vhdl.Evaluation.Eval_Static_Expr (E);
               begin
                  if Res /= Null_Node then
                     if Get_Kind (Res) = Iir_Kind_Integer_Literal then
                        Ok := True;
                        Val := Get_Value (Res);
                     elsif Get_Kind (Res) = Iir_Kind_Enumeration_Literal then
                        Ok := True;
                        Val := Int64 (Get_Enum_Pos (Res));
                     end if;
                  end if;
               end;
            end if;
      end case;
   exception
      when others =>
         Ok := False;
         Val := 0;
   end Eval_Static_Int;

   ---------------------------------------------------------------------------
   --  Clock edge & reset pattern recognition (IEEE 1076.6)
   ---------------------------------------------------------------------------

   function Is_Rising_Or_Falling
     (Cond     : Node;
      Is_Rise  : out Boolean;
      Clk_Expr : out Node;
      En_Expr  : out Node) return Boolean
   is
      C : Node := Cond;
   begin
      Is_Rise := True;
      Clk_Expr := Null_Node;
      En_Expr := Null_Node;
      if C = Null_Node then
         return False;
      end if;
      while Get_Kind (C) = Iir_Kind_Parenthesis_Expression loop
         C := Get_Expression (C);
      end loop;

      --  rising_edge(clk) / falling_edge(clk)
      if Get_Kind (C) = Iir_Kind_Function_Call then
         declare
            Imp : constant Node := Get_Implementation (C);
            Def : constant Iir_Predefined_Functions :=
              (if Imp /= Null_Node then Get_Implicit_Definition (Imp)
               else Iir_Predefined_None);
            Assoc : constant Node := Get_Parameter_Association_Chain (C);
         begin
            if Def in Iir_Predefined_Ieee_1164_Rising_Edge
                    | Iir_Predefined_Bit_Rising_Edge
                    | Iir_Predefined_Boolean_Rising_Edge
            then
               Is_Rise := True;
               if Assoc /= Null_Node then
                  Clk_Expr := Get_Actual (Assoc);
                  return True;
               end if;
            elsif Def in Iir_Predefined_Ieee_1164_Falling_Edge
                       | Iir_Predefined_Bit_Falling_Edge
                       | Iir_Predefined_Boolean_Falling_Edge
            then
               Is_Rise := False;
               if Assoc /= Null_Node then
                  Clk_Expr := Get_Actual (Assoc);
                  return True;
               end if;
            end if;
         end;
      end if;

      --  clk'event and clk = '1', or rising_edge(clk) and en
      if Get_Kind (C) = Iir_Kind_And_Operator then
         declare
            L : Node := Get_Left (C);
            R : Node := Get_Right (C);
            Ev_Node  : Node := Null_Node;
            Cmp_Node : Node := Null_Node;
            Dummy_En : Node := Null_Node;
         begin
            while L /= Null_Node and then Get_Kind (L) = Iir_Kind_Parenthesis_Expression loop
               L := Get_Expression (L);
            end loop;
            while R /= Null_Node and then Get_Kind (R) = Iir_Kind_Parenthesis_Expression loop
               R := Get_Expression (R);
            end loop;
            if L /= Null_Node and then Get_Kind (L) = Iir_Kind_Event_Attribute then
               Ev_Node := L; Cmp_Node := R;
            elsif R /= Null_Node and then Get_Kind (R) = Iir_Kind_Event_Attribute then
               Ev_Node := R; Cmp_Node := L;
            end if;
            if Ev_Node /= Null_Node and then Cmp_Node /= Null_Node
              and then Get_Kind (Cmp_Node) = Iir_Kind_Equality_Operator
            then
               declare
                  Cl : constant Node := Get_Left (Cmp_Node);
                  Cr : constant Node := Get_Right (Cmp_Node);
                  Lit : Node := Null_Node;
               begin
                  if Get_Kind (Cr) = Iir_Kind_Character_Literal then
                     Lit := Cr;
                  elsif Get_Kind (Cl) = Iir_Kind_Character_Literal then
                     Lit := Cl;
                  end if;
                  if Lit /= Null_Node then
                     declare
                        Img : constant String := Ident_Str (Get_Identifier (Lit));
                     begin
                        if Img = "'1'" then
                           Is_Rise := True;
                           Clk_Expr := Get_Prefix (Ev_Node);
                           return True;
                        elsif Img = "'0'" then
                           Is_Rise := False;
                           Clk_Expr := Get_Prefix (Ev_Node);
                           return True;
                        end if;
                     end;
                  end if;
               end;
            end if;

            --  `rising_edge(clk) and en` or `en and rising_edge(clk)`
            if Is_Rising_Or_Falling (L, Is_Rise, Clk_Expr, Dummy_En)
              and then Dummy_En = Null_Node
            then
               En_Expr := R;
               return True;
            elsif Is_Rising_Or_Falling (R, Is_Rise, Clk_Expr, Dummy_En)
              and then Dummy_En = Null_Node
            then
               En_Expr := L;
               return True;
            end if;
         end;
      end if;

      return False;
   end Is_Rising_Or_Falling;

   --  Extract async reset signal and edge polarity from `rst = '0'`, `rst = '1'`,
   --  `rst /= '0'`, `not rst`, or bare `rst`.
   function Extract_Reset_Edge
     (Cond     : Node;
      Is_Pos   : out Boolean;
      Rst_Expr : out Node) return Boolean
   is
      C : Node := Cond;
   begin
      Is_Pos := True;
      Rst_Expr := Null_Node;
      if C = Null_Node then
         return False;
      end if;
      while Get_Kind (C) = Iir_Kind_Parenthesis_Expression loop
         C := Get_Expression (C);
      end loop;

      if Get_Kind (C) = Iir_Kind_Condition_Operator then
         C := Get_Operand (C);
      end if;

      if Get_Kind (C) = Iir_Kind_Not_Operator then
         Is_Pos := False;
         Rst_Expr := Get_Operand (C);
         return True;
      end if;

      if Get_Kind (C) in Iir_Kind_Equality_Operator | Iir_Kind_Inequality_Operator then
         declare
            L   : constant Node := Get_Left (C);
            R   : constant Node := Get_Right (C);
            Is_Eq : constant Boolean := Get_Kind (C) = Iir_Kind_Equality_Operator;
            Lit : Node := Null_Node;
            Sig : Node := Null_Node;
         begin
            if Get_Kind (R) in Iir_Kind_Character_Literal | Iir_Kind_Enumeration_Literal then
               Lit := R; Sig := L;
            elsif Get_Kind (L) in Iir_Kind_Character_Literal | Iir_Kind_Enumeration_Literal then
               Lit := L; Sig := R;
            elsif Get_Kind (R) = Iir_Kind_Simple_Name
              and then Get_Kind (Get_Named_Entity (R)) = Iir_Kind_Enumeration_Literal
            then
               Lit := Get_Named_Entity (R); Sig := L;
            elsif Get_Kind (L) = Iir_Kind_Simple_Name
              and then Get_Kind (Get_Named_Entity (L)) = Iir_Kind_Enumeration_Literal
            then
               Lit := Get_Named_Entity (L); Sig := R;
            end if;
            if Lit /= Null_Node then
               declare
                  Img : constant String := To_Lower (Ident_Str (Get_Identifier (Lit)));
               begin
                  if Img = "'1'" or else Img = "true" then
                     Is_Pos := Is_Eq;
                     Rst_Expr := Sig;
                     return True;
                  elsif Img = "'0'" or else Img = "false" then
                     Is_Pos := not Is_Eq;
                     Rst_Expr := Sig;
                     return True;
                  end if;
               end;
            end if;
         end;
      end if;

      if Get_Kind (C) in Iir_Kind_Simple_Name | Iir_Kind_Indexed_Name
                       | Iir_Kind_Selected_Element
      then
         Is_Pos := True;
         Rst_Expr := C;
         return True;
      end if;

      return False;
   end Extract_Reset_Edge;

   ---------------------------------------------------------------------------
   --  Aggregate emitter
   ---------------------------------------------------------------------------

   function Emit_Aggregate
     (Cx       : Mod_Ctx_Acc;
      Syn_Inst : Synth_Instance_Acc;
      Aggr     : Node;
      Exp_Typ  : Type_Acc;
      Exp_Ast  : Node) return U32
   is
      Span : constant Sc_Span := Node_Span (Aggr);
      T    : Type_Acc := Exp_Typ;
      Ast  : Node := Exp_Ast;
   begin
      if Ast = Null_Node then
         Ast := Get_Type (Aggr);
      end if;
      if T = null or else not Is_Bounded_Type (T) then
         T := Get_Ast_Type_Acc (Syn_Inst, Ast);
      end if;
      if T = null then
         return Expr_Const_U64 (Cx.B, 0, Make_Logic_Ty (Cx.B), Span);
      end if;

      declare
         Ty_Idx : constant U32 := Emit_Type (Cx.B, T, Ast, Span);
      begin
         --  Record aggregate -> Expr::Pattern in field declaration order.
         if T.Kind = Type_Record then
            declare
               N_F : constant Natural := Natural (T.Rec.Len);
               Base_Ast : constant Node := Get_Base_Type (Ast);
               Els : constant Iir_Flist :=
                 Get_Elements_Declaration_List (Base_Ast);
               Items : aliased U32_Array (0 .. Natural'Max (1, N_F) - 1) :=
                 (others => No_Idx);
               Ch : Node := Get_Association_Choices_Chain (Aggr);
               Pos_Idx : Natural := 0;
               Expr_N  : Node := Null_Node;
            begin
               while Ch /= Null_Node loop
                  if Get_Associated_Expr (Ch) /= Null_Node then
                     Expr_N := Get_Associated_Expr (Ch);
                  end if;
                  case Get_Kind (Ch) is
                     when Iir_Kind_Choice_By_None =>
                        if Pos_Idx < N_F then
                           declare
                              El_N : constant Node := Get_Nth_Element (Els, Pos_Idx);
                              Ft   : constant Type_Acc :=
                                T.Rec.E (Iir_Index32 (Pos_Idx + 1)).Typ;
                              Fty  : constant U32 :=
                                Emit_Type (Cx.B, Ft, Get_Type (El_N), Span);
                              Ev   : constant U32 :=
                                Emit_Expr (Cx, Syn_Inst, Expr_N, Ft, Get_Type (El_N));
                           begin
                              Items (Pos_Idx) := Coerce_Expr (Cx.B, Ev, Fty, Span);
                           end;
                           Pos_Idx := Pos_Idx + 1;
                        end if;

                     when Iir_Kind_Choice_By_Name =>
                        declare
                           El_N : constant Node := Get_Named_Entity (Get_Choice_Name (Ch));
                           Idx  : constant Natural := Natural (Get_Element_Position (El_N));
                           Ft   : constant Type_Acc := T.Rec.E (Iir_Index32 (Idx + 1)).Typ;
                           Fty  : constant U32 :=
                             Emit_Type (Cx.B, Ft, Get_Type (El_N), Span);
                           Ev   : constant U32 :=
                             Emit_Expr (Cx, Syn_Inst, Expr_N, Ft, Get_Type (El_N));
                        begin
                           if Idx < N_F then
                              Items (Idx) := Coerce_Expr (Cx.B, Ev, Fty, Span);
                           end if;
                        end;

                     when Iir_Kind_Choice_By_Others =>
                        for I in 0 .. N_F - 1 loop
                           if Items (I) = No_Idx then
                              declare
                                 El_N : constant Node := Get_Nth_Element (Els, I);
                                 Ft   : constant Type_Acc :=
                                   T.Rec.E (Iir_Index32 (I + 1)).Typ;
                                 Fty  : constant U32 :=
                                   Emit_Type (Cx.B, Ft, Get_Type (El_N), Span);
                                 Ev   : constant U32 :=
                                   Emit_Expr (Cx, Syn_Inst, Expr_N, Ft, Get_Type (El_N));
                              begin
                                 Items (I) := Coerce_Expr (Cx.B, Ev, Fty, Span);
                              end;
                           end if;
                        end loop;

                     when others =>
                        null;
                  end case;
                  Ch := Get_Chain (Ch);
               end loop;
               for I in 0 .. N_F - 1 loop
                  if Items (I) = No_Idx then
                     declare
                        El_N : constant Node := Get_Nth_Element (Els, I);
                        Ft   : constant Type_Acc := T.Rec.E (Iir_Index32 (I + 1)).Typ;
                        Fty  : constant U32 :=
                          Emit_Type (Cx.B, Ft, Get_Type (El_N), Span);
                     begin
                        Items (I) := Expr_Const_U64 (Cx.B, 0, Fty, Span);
                     end;
                  end if;
               end loop;
               return Expr_Pattern (Cx.B, Items (0)'Address, U32 (N_F), Ty_Idx, Span);
            end;
         end if;

         --  Vector or unpacked Array aggregate.
         if T.Kind in Type_Vector | Type_Array then
            declare
               Len    : constant Natural := Natural (T.Abound.Len);
               B_Left : constant Int64 := Int64 (T.Abound.Left);
               B_Dir  : constant Direction_Type := T.Abound.Dir;
               Base_Ast : constant Node :=
                 (if Ast /= Null_Node then Get_Base_Type (Ast) else Null_Node);
               El_Ast : constant Node :=
                 (if Base_Ast /= Null_Node
                    and then Get_Kind (Base_Ast) = Iir_Kind_Array_Type_Definition
                  then Get_Element_Subtype (Base_Ast)
                  else Null_Node);
               El_Ty  : constant U32 := Emit_Type (Cx.B, T.Arr_El, El_Ast, Span);
               Ch_First : constant Node := Get_Association_Choices_Chain (Aggr);
            begin
               if Len = 0 then
                  return Expr_Const_U64 (Cx.B, 0, Ty_Idx, Span);
               end if;

               --  Fast path for single `(others => expr)` on a vector.
               if T.Kind = Type_Vector
                 and then Ch_First /= Null_Node
                 and then Get_Kind (Ch_First) = Iir_Kind_Choice_By_Others
                 and then Get_Chain (Ch_First) = Null_Node
               then
                  declare
                     Ev : constant U32 := Emit_Expr
                       (Cx, Syn_Inst, Get_Associated_Expr (Ch_First), T.Arr_El, El_Ast);
                     Cv : constant U32 := Coerce_Expr (Cx.B, Ev, El_Ty, Span);
                  begin
                     return Expr_Repl (Cx.B, U32 (Len), Cv, Ty_Idx, Span);
                  end;
               end if;

               --  General positional / indexed / range / others aggregate.
               declare
                  Items : aliased U32_Array (0 .. Len - 1) := (others => No_Idx);
                  Ch    : Node := Ch_First;
                  Pos_I : Natural := 0;
                  Expr_N : Node := Null_Node;

                  function Idx_To_Slot (Idx : Int64) return Integer is
                  begin
                     if B_Dir = Dir_To then
                        return Integer (Idx - B_Left);
                     else
                        return Integer (B_Left - Idx);
                     end if;
                  end Idx_To_Slot;
               begin
                  while Ch /= Null_Node loop
                     if Get_Associated_Expr (Ch) /= Null_Node then
                        Expr_N := Get_Associated_Expr (Ch);
                     end if;
                     case Get_Kind (Ch) is
                        when Iir_Kind_Choice_By_None =>
                           if Pos_I < Len then
                              declare
                                 Ev : constant U32 := Emit_Expr
                                   (Cx, Syn_Inst, Expr_N, T.Arr_El, El_Ast);
                              begin
                                 Items (Pos_I) := Coerce_Expr (Cx.B, Ev, El_Ty, Span);
                              end;
                              Pos_I := Pos_I + 1;
                           end if;

                        when Iir_Kind_Choice_By_Expression =>
                           declare
                              Ok : Boolean;
                              Iv : Int64;
                              Slot : Integer;
                           begin
                              Eval_Static_Int
                                (Cx, Syn_Inst, Get_Choice_Expression (Ch), Ok, Iv);
                              if Ok then
                                 Slot := Idx_To_Slot (Iv);
                                 if Slot in 0 .. Len - 1 then
                                    declare
                                       Ev : constant U32 := Emit_Expr
                                         (Cx, Syn_Inst, Expr_N, T.Arr_El, El_Ast);
                                    begin
                                       Items (Slot) := Coerce_Expr (Cx.B, Ev, El_Ty, Span);
                                    end;
                                 end if;
                              end if;
                           end;

                        when Iir_Kind_Choice_By_Range =>
                           declare
                              Rng  : constant Node := Get_Choice_Range (Ch);
                              L_Ok, R_Ok : Boolean;
                              Lv, Rv : Int64;
                              Lo, Hi : Int64;
                           begin
                              if Get_Kind (Rng) = Iir_Kind_Range_Expression then
                                 Eval_Static_Int (Cx, Syn_Inst, Get_Left_Limit (Rng), L_Ok, Lv);
                                 Eval_Static_Int (Cx, Syn_Inst, Get_Right_Limit (Rng), R_Ok, Rv);
                              else
                                 declare
                                    Dr : Discrete_Range_Type;
                                 begin
                                    Elab.Vhdl_Types.Synth_Discrete_Range (Syn_Inst, Rng, Dr);
                                    L_Ok := True; R_Ok := True;
                                    Lv := Dr.Left; Rv := Dr.Right;
                                 exception
                                    when others =>
                                       L_Ok := False; R_Ok := False;
                                 end;
                              end if;
                              if L_Ok and then R_Ok then
                                 Lo := Int64'Min (Lv, Rv);
                                 Hi := Int64'Max (Lv, Rv);
                                 for K in Lo .. Hi loop
                                    declare
                                       Slot : constant Integer := Idx_To_Slot (K);
                                    begin
                                       if Slot in 0 .. Len - 1 then
                                          declare
                                             Ev : constant U32 := Emit_Expr
                                               (Cx, Syn_Inst, Expr_N, T.Arr_El, El_Ast);
                                          begin
                                             Items (Slot) := Coerce_Expr (Cx.B, Ev, El_Ty, Span);
                                          end;
                                       end if;
                                    end;
                                 end loop;
                              end if;
                           end;

                        when Iir_Kind_Choice_By_Others =>
                           for I in 0 .. Len - 1 loop
                              if Items (I) = No_Idx then
                                 declare
                                    Ev : constant U32 := Emit_Expr
                                      (Cx, Syn_Inst, Expr_N, T.Arr_El, El_Ast);
                                 begin
                                    Items (I) := Coerce_Expr (Cx.B, Ev, El_Ty, Span);
                                 end;
                              end if;
                           end loop;

                        when others =>
                           null;
                     end case;
                     Ch := Get_Chain (Ch);
                  end loop;

                  for I in 0 .. Len - 1 loop
                     if Items (I) = No_Idx then
                        Items (I) := Expr_Const_U64 (Cx.B, 0, El_Ty, Span);
                     end if;
                  end loop;

                  if T.Kind = Type_Vector then
                     return Expr_Concat (Cx.B, Items (0)'Address, U32 (Len), Ty_Idx, Span);
                  else
                     return Expr_Pattern (Cx.B, Items (0)'Address, U32 (Len), Ty_Idx, Span);
                  end if;
               end;
            end;
         end if;

         return Expr_Const_U64 (Cx.B, 0, Ty_Idx, Span);
      end;
   end Emit_Aggregate;

   ---------------------------------------------------------------------------
   --  Subprogram monomorphization & emission (user functions & procedures)
   ---------------------------------------------------------------------------

   function Find_Or_Emit_Sub
     (Cx            : Mod_Ctx_Acc;
      Syn_Inst      : Synth_Instance_Acc;
      Imp           : Node;
      Arg_Typs      : Type_Acc_Arr;
      Arg_Has_Const : Bool_Arr;
      Arg_Consts    : Int64_Arr;
      Num_Args      : Natural;
      Ret_Typ       : Type_Acc;
      Sub_Idx       : out U32;
      Ret_Ty        : out U32;
      Formal_Tys    : out U32_Array;
      Formal_Dirs   : out Int_Array) return Boolean
   is
      Bod : constant Node := Get_Subprogram_Body (Imp);
      Span : constant Sc_Span := Node_Span (Imp);
   begin
      Sub_Idx := No_Idx;
      Ret_Ty := Make_Logic_Ty (Cx.B);
      Formal_Tys := (others => No_Idx);
      Formal_Dirs := (others => Dir_In);
      if Bod = Null_Node then
         return False;
      end if;

      --  Check specialization cache.
      for I in 1 .. Cx.Num_Subs loop
         if Cx.Subs (I).Imp = Imp and then Cx.Subs (I).Num_Args = Num_Args then
            declare
               Match : Boolean := True;
            begin
               for A in 1 .. Num_Args loop
                  if Arg_Typs (A) /= null and then Cx.Subs (I).Arg_Typs (A) /= null then
                     if not Are_Types_Equal (Arg_Typs (A), Cx.Subs (I).Arg_Typs (A)) then
                        Match := False;
                        exit;
                     end if;
                  end if;
                  if Arg_Has_Const (A) /= Cx.Subs (I).Arg_Has_Const (A)
                    or else (Arg_Has_Const (A) and then Arg_Consts (A) /= Cx.Subs (I).Arg_Consts (A))
                  then
                     Match := False;
                     exit;
                  end if;
               end loop;
               if Match and then Ret_Typ /= null and then Cx.Subs (I).Ret_Typ /= null then
                  if not Are_Types_Equal (Ret_Typ, Cx.Subs (I).Ret_Typ) then
                     Match := False;
                  end if;
               end if;
               if Match then
                  Sub_Idx := Cx.Subs (I).Sub_Idx;
                  Ret_Ty := Cx.Subs (I).Ret_Ty;
                  for A in 0 .. Max_Sub_Args - 1 loop
                     if A in Formal_Tys'Range then
                        Formal_Tys (A) := Cx.Subs (I).Formal_Tys (A);
                     end if;
                     if A in Formal_Dirs'Range then
                        Formal_Dirs (A) := Cx.Subs (I).Formal_Dirs (A);
                     end if;
                  end loop;
                  return True;
               end if;
            end;
         end if;
      end loop;

      --  Specialize and emit this subprogram into the current module.
      declare
         Saved_Locals  : constant Natural := Cx.Num_Locals;
         Saved_In_Sub  : constant Boolean := Cx.In_Sub;
         Saved_Ret_Var : constant U32 := Cx.Cur_Ret_Var;
         Saved_Ret_Typ : constant Type_Acc := Cx.Cur_Ret_Typ;
         Saved_Ret_Ast : constant Node := Cx.Cur_Ret_Ast;
         Saved_Ret_Ty  : constant U32 := Cx.Cur_Ret_Ty;

         Is_Func  : constant Boolean :=
           Get_Kind (Imp) = Iir_Kind_Function_Declaration;
         Ret_Ast  : constant Node :=
           (if Is_Func then Get_Return_Type (Imp) else Null_Node);
         R_Typ    : Type_Acc := Ret_Typ;
         R_Ty     : U32 := No_Idx;
         R_Var    : U32 := No_Idx;

         Arg_Dirs : aliased Int_Array (0 .. Max_Sub_Args - 1) := (others => Dir_In);
         Arg_Vars : aliased U32_Array (0 .. Max_Sub_Args - 1) := (others => No_Idx);
         Arg_Ftys : U32_Array (0 .. Max_Sub_Args - 1) := (others => No_Idx);
         N_Arg    : Natural := 0;
         Inter    : Node := Get_Interface_Declaration_Chain (Imp);
         Decl     : Node;
         Stmts    : aliased U32_Array (0 .. 1023);
         N_Stmts  : Natural := 0;
         Body_S   : U32;
         S_Name   : aliased constant String :=
           Node_Name (Imp) & "$s" & Int_Image (Int64 (Cx.Sub_Seq));
      begin
         Cx.Sub_Seq := Cx.Sub_Seq + 1;
         Cx.In_Sub := True;

         --  Create formal parameter variables.
         while Inter /= Null_Node and then N_Arg < Max_Sub_Args loop
            N_Arg := N_Arg + 1;
            declare
               Pt : constant Type_Acc :=
                 (if N_Arg <= Num_Args and then Arg_Typs (N_Arg) /= null then
                     Arg_Typs (N_Arg)
                  else Get_Ast_Type_Acc (Syn_Inst, Get_Type (Inter)));
               Pty : constant U32 := Emit_Type (Cx.B, Pt, Get_Type (Inter), Node_Span (Inter));
               Pname : aliased constant String := Node_Name (Inter);
               Pvar  : constant U32 := Module_Var
                 (Cx.B, Str_Addr (Pname), U32 (Pname'Length),
                  Var_Local, Pty, No_Idx, 0, Node_Span (Inter));
               Dir   : int := Dir_In;
            begin
               if Get_Kind (Inter) /= Iir_Kind_Interface_Constant_Declaration then
                  case Get_Mode (Inter) is
                     when Iir_In_Mode    => Dir := Dir_In;
                     when Iir_Out_Mode | Iir_Buffer_Mode => Dir := Dir_Out;
                     when Iir_Inout_Mode => Dir := Dir_Inout;
                     when others         => Dir := Dir_In;
                  end case;
               end if;
               Arg_Dirs (N_Arg - 1) := Dir;
               Arg_Vars (N_Arg - 1) := Pvar;
               Arg_Ftys (N_Arg - 1) := Pty;
               Push_Local
                 (Cx, Inter, Pvar, Pty, Pt, Get_Type (Inter),
                  Has_Const => Dir = Dir_In and then N_Arg <= Num_Args and then Arg_Has_Const (N_Arg),
                  Const_Val => (if N_Arg <= Num_Args then Arg_Consts (N_Arg) else 0));
            end;
            Inter := Get_Chain (Inter);
         end loop;

         --  Determine return type and create return variable for functions.
         if Is_Func then
            if R_Typ = null or else not Is_Bounded_Type (R_Typ) then
               R_Typ := Resolve_Local_Type (Cx, Syn_Inst, Ret_Ast);
            end if;
            if (R_Typ = null or else not Is_Bounded_Type (R_Typ))
              and then N_Arg >= 1
            then
               --  Common VHDL idiom: unconstrained return same length as arg 1.
               R_Typ := Arg_Typs (1);
            end if;
            R_Ty := Emit_Type (Cx.B, R_Typ, Ret_Ast, Span);
            declare
               Rname : aliased constant String := "$ret";
            begin
               R_Var := Module_Var
                 (Cx.B, Str_Addr (Rname), U32 (Rname'Length),
                  Var_Local, R_Ty, No_Idx, 0, Span);
            end;
            Cx.Cur_Ret_Var := R_Var;
            Cx.Cur_Ret_Typ := R_Typ;
            Cx.Cur_Ret_Ast := Ret_Ast;
            Cx.Cur_Ret_Ty  := R_Ty;
            Ret_Ty := R_Ty;
         else
            Cx.Cur_Ret_Var := No_Idx;
            Cx.Cur_Ret_Typ := null;
            Cx.Cur_Ret_Ast := Null_Node;
            Cx.Cur_Ret_Ty  := Make_Bool_Ty (Cx.B);
            Ret_Ty := Cx.Cur_Ret_Ty;
         end if;

         --  Local declarations in subprogram body.
         Decl := Get_Declaration_Chain (Bod);
         while Decl /= Null_Node loop
            case Get_Kind (Decl) is
               when Iir_Kind_Variable_Declaration
                 | Iir_Kind_Constant_Declaration =>
                  declare
                     Dt    : constant Type_Acc :=
                       Resolve_Local_Type (Cx, Syn_Inst, Get_Type (Decl));
                     Dty   : constant U32 :=
                       Emit_Type (Cx.B, Dt, Get_Type (Decl), Node_Span (Decl));
                     Dname : aliased constant String := Node_Name (Decl);
                     Def_E : constant Node := Get_Default_Value (Decl);
                     Init  : U32 := No_Idx;
                     Dvar  : U32;
                     C_Ok  : Boolean := False;
                     C_Val : Int64 := 0;
                  begin
                     if Def_E /= Null_Node then
                        if Get_Kind (Decl) = Iir_Kind_Constant_Declaration then
                           Eval_Static_Int (Cx, Syn_Inst, Def_E, C_Ok, C_Val);
                        end if;
                        Init := Coerce_Expr
                          (Cx.B,
                           Emit_Expr (Cx, Syn_Inst, Def_E, Dt, Get_Type (Decl)),
                           Dty, Node_Span (Decl));
                     end if;
                     Dvar := Module_Var
                       (Cx.B, Str_Addr (Dname), U32 (Dname'Length),
                        Var_Local, Dty, No_Idx, 0, Node_Span (Decl));
                     Push_Local (Cx, Decl, Dvar, Dty, Dt, Get_Type (Decl), C_Ok, C_Val);
                     if N_Stmts < Stmts'Length then
                        Stmts (N_Stmts) :=
                          Stmt_Local (Cx.B, Dvar, Init, Node_Span (Decl));
                        N_Stmts := N_Stmts + 1;
                     end if;
                  end;
               when others =>
                  null;
            end case;
            Decl := Get_Chain (Decl);
         end loop;

         --  Subprogram statements.
         declare
            S : Node := Get_Sequential_Statement_Chain (Bod);
         begin
            while S /= Null_Node loop
               if N_Stmts < Stmts'Length then
                  Stmts (N_Stmts) := Emit_Stmt (Cx, Syn_Inst, S);
                  N_Stmts := N_Stmts + 1;
               end if;
               S := Get_Chain (S);
            end loop;
         end;

         if N_Stmts = 0 then
            Body_S := Stmt_Empty (Cx.B, Span);
         elsif N_Stmts = 1 then
            Body_S := Stmts (0);
         else
            Body_S := Stmt_Block (Cx.B, Stmts (0)'Address, U32 (N_Stmts), Span);
         end if;

         Sub_Idx := Module_Sub
           (Cx.B,
            Str_Addr (S_Name), U32 (S_Name'Length),
            R_Var,
            (if N_Arg > 0 then Arg_Dirs (0)'Address else System.Null_Address),
            (if N_Arg > 0 then Arg_Vars (0)'Address else System.Null_Address),
            U32 (N_Arg),
            Body_S,
            Span);

         --  Restore caller state.
         Cx.Num_Locals  := Saved_Locals;
         Cx.In_Sub      := Saved_In_Sub;
         Cx.Cur_Ret_Var := Saved_Ret_Var;
         Cx.Cur_Ret_Typ := Saved_Ret_Typ;
         Cx.Cur_Ret_Ast := Saved_Ret_Ast;
         Cx.Cur_Ret_Ty  := Saved_Ret_Ty;

         for A in 0 .. Max_Sub_Args - 1 loop
            if A in Formal_Tys'Range then
               Formal_Tys (A) := Arg_Ftys (A);
            end if;
            if A in Formal_Dirs'Range then
               Formal_Dirs (A) := Arg_Dirs (A);
            end if;
         end loop;

         if Cx.Num_Subs < Max_Subs then
            Cx.Num_Subs := Cx.Num_Subs + 1;
            Cx.Subs (Cx.Num_Subs) :=
              (Imp => Imp, Num_Args => Num_Args, Arg_Typs => Arg_Typs,
               Arg_Has_Const => Arg_Has_Const, Arg_Consts => Arg_Consts,
               Formal_Tys => Arg_Ftys, Formal_Dirs => Arg_Dirs,
               Ret_Typ => R_Typ, Sub_Idx => Sub_Idx, Ret_Ty => Ret_Ty);
         end if;
         return True;
      end;
   end Find_Or_Emit_Sub;

   ---------------------------------------------------------------------------
   --  Predefined & IEEE operator emission
   ---------------------------------------------------------------------------

   function Emit_Binary_With_Width
     (B      : System.Address;
      Op     : int;
      A, R   : U32;
      Is_Sgn : Boolean;
      Is_Fs  : Boolean;
      Res_W  : U32;
      Res_Ty : U32;
      Span   : Sc_Span) return U32
   is
      Op_Ty : constant U32 := Make_Bits_Type (B, Res_W, Is_Sgn, Is_Fs);
      Ac    : constant U32 := Coerce_Expr (B, A, Op_Ty, Span);
      Rc    : constant U32 := Coerce_Expr (B, R, Op_Ty, Span);
   begin
      return Expr_Binary (B, Op, Ac, Rc, Res_Ty, Span);
   end Emit_Binary_With_Width;

   function Emit_Predefined_Call
     (Cx       : Mod_Ctx_Acc;
      Syn_Inst : Synth_Instance_Acc;
      Call     : Node;
      Def      : Iir_Predefined_Functions;
      Exp_Typ  : Type_Acc;
      Exp_Ast  : Node;
      Handled  : out Boolean) return U32
   is
      Span  : constant Sc_Span := Node_Span (Call);
      Assoc : Node := Get_Parameter_Association_Chain (Call);
      Arg1  : Node := Null_Node;
      Arg2  : Node := Null_Node;
      A1, A2 : U32;
   begin
      Handled := True;
      if Assoc /= Null_Node then
         Arg1 := Get_Actual (Assoc);
         Assoc := Get_Chain (Assoc);
         if Assoc /= Null_Node then
            Arg2 := Get_Actual (Assoc);
         end if;
      end if;

      case Def is
         --  numeric_std / numeric_bit conversions
         when Iir_Predefined_Ieee_Numeric_Std_Toint_Uns_Nat
           | Iir_Predefined_Ieee_Numeric_Std_Toint_Sgn_Int =>
            A1 := Emit_Expr (Cx, Syn_Inst, Arg1);
            declare
               Is_Sgn : constant Boolean :=
                 Def = Iir_Predefined_Ieee_Numeric_Std_Toint_Sgn_Int;
               W      : constant U32 := Type_Width (Cx.B, Expr_Type (Cx.B, A1));
               Dst_Ty : constant U32 := Make_Bits_Type (Cx.B, U32'Max (W, 1), Is_Sgn, False);
            begin
               return Coerce_Expr (Cx.B, A1, Dst_Ty, Span);
            end;

         when Iir_Predefined_Ieee_Numeric_Std_Touns_Nat_Nat_Uns
           | Iir_Predefined_Ieee_Numeric_Std_Tosgn_Int_Nat_Sgn =>
            declare
               Is_Sgn : constant Boolean :=
                 Def = Iir_Predefined_Ieee_Numeric_Std_Tosgn_Int_Nat_Sgn;
               Ok : Boolean;
               W_Val : Int64;
               W : U32 := 32;
               Dst_Ty : U32;
            begin
               Eval_Static_Int (Cx, Syn_Inst, Arg2, Ok, W_Val);
               if Ok and then W_Val > 0 then
                  W := U32 (W_Val);
               elsif Exp_Typ /= null and then Exp_Typ.W > 0 then
                  W := U32 (Exp_Typ.W);
               end if;
               Dst_Ty := Make_Bits_Type (Cx.B, W, Is_Sgn, True, True, I32 (W - 1), 0);
               A1 := Emit_Expr (Cx, Syn_Inst, Arg1);
               return Coerce_Expr (Cx.B, A1, Dst_Ty, Span);
            end;

         when Iir_Predefined_Ieee_Numeric_Std_Resize_Uns_Nat
           | Iir_Predefined_Ieee_Numeric_Std_Resize_Sgn_Nat
           | Iir_Predefined_Ieee_Numeric_Std_Resize_Uns_Uns
           | Iir_Predefined_Ieee_Numeric_Std_Resize_Sgn_Sgn =>
            declare
               Is_Sgn : constant Boolean :=
                 Def in Iir_Predefined_Ieee_Numeric_Std_Resize_Sgn_Nat
                      | Iir_Predefined_Ieee_Numeric_Std_Resize_Sgn_Sgn;
               Ok : Boolean := False;
               W_Val : Int64 := 0;
               W : U32 := 1;
               Dst_Ty : U32;
            begin
               if Def in Iir_Predefined_Ieee_Numeric_Std_Resize_Uns_Nat
                       | Iir_Predefined_Ieee_Numeric_Std_Resize_Sgn_Nat
               then
                  Eval_Static_Int (Cx, Syn_Inst, Arg2, Ok, W_Val);
                  if Ok and then W_Val > 0 then
                     W := U32 (W_Val);
                  end if;
               else
                  declare
                     T2 : constant Type_Acc := Resolve_Expr_Type (Cx, Syn_Inst, Arg2);
                  begin
                     if T2 /= null and then T2.W > 0 then
                        W := U32 (T2.W);
                     end if;
                  end;
               end if;
               if W = 1 and then Exp_Typ /= null and then Exp_Typ.W > 1 then
                  W := U32 (Exp_Typ.W);
               end if;
               Dst_Ty := Make_Bits_Type (Cx.B, W, Is_Sgn, True, True, I32 (W - 1), 0);
               A1 := Emit_Expr (Cx, Syn_Inst, Arg1);
               return Coerce_Expr (Cx.B, A1, Dst_Ty, Span);
            end;

         --  shift_left / shift_right / rotate_left / rotate_right
         when Iir_Predefined_Ieee_Numeric_Std_Shf_Left_Uns_Nat
           | Iir_Predefined_Ieee_Numeric_Std_Shf_Right_Uns_Nat
           | Iir_Predefined_Ieee_Numeric_Std_Shf_Left_Sgn_Nat
           | Iir_Predefined_Ieee_Numeric_Std_Shf_Right_Sgn_Nat =>
            A1 := Emit_Expr (Cx, Syn_Inst, Arg1);
            A2 := Emit_Expr (Cx, Syn_Inst, Arg2);
            declare
               T1 : constant U32 := Expr_Type (Cx.B, A1);
               Op : constant int :=
                 (case Def is
                     when Iir_Predefined_Ieee_Numeric_Std_Shf_Left_Uns_Nat  => Bin_Shl,
                     when Iir_Predefined_Ieee_Numeric_Std_Shf_Right_Uns_Nat => Bin_Shr,
                     when Iir_Predefined_Ieee_Numeric_Std_Shf_Left_Sgn_Nat  => Bin_Ashl,
                     when others => Bin_Ashr);
            begin
               return Expr_Binary (Cx.B, Op, A1, A2, T1, Span);
            end;

         when Iir_Predefined_Ieee_Numeric_Std_Rot_Left_Uns_Nat
           | Iir_Predefined_Ieee_Numeric_Std_Rot_Right_Uns_Nat
           | Iir_Predefined_Ieee_Numeric_Std_Rot_Left_Sgn_Nat
           | Iir_Predefined_Ieee_Numeric_Std_Rot_Right_Sgn_Nat =>
            A1 := Emit_Expr (Cx, Syn_Inst, Arg1);
            A2 := Emit_Expr (Cx, Syn_Inst, Arg2);
            declare
               T1 : constant U32 := Expr_Type (Cx.B, A1);
               W  : constant U32 := Type_Width (Cx.B, T1);
               Sh_Ty : constant U32 := Make_Bits_Type (Cx.B, 32, False, False);
               N_Sh  : constant U32 := Expr_Binary
                 (Cx.B, Bin_Mod, Coerce_Expr (Cx.B, A2, Sh_Ty, Span),
                  Expr_Const_U64 (Cx.B, U64 (W), Sh_Ty, Span), Sh_Ty, Span);
               A1_B  : constant U32 := Emit_Expr (Cx, Syn_Inst, Arg1);
               A2_B  : constant U32 := Emit_Expr (Cx, Syn_Inst, Arg2);
               N_Sh_B : constant U32 := Expr_Binary
                 (Cx.B, Bin_Mod, Coerce_Expr (Cx.B, A2_B, Sh_Ty, Span),
                  Expr_Const_U64 (Cx.B, U64 (W), Sh_Ty, Span), Sh_Ty, Span);
               Inv_N : constant U32 := Expr_Binary
                 (Cx.B, Bin_Sub, Expr_Const_U64 (Cx.B, U64 (W), Sh_Ty, Span),
                  N_Sh_B, Sh_Ty, Span);
               Is_Left : constant Boolean :=
                 Def in Iir_Predefined_Ieee_Numeric_Std_Rot_Left_Uns_Nat
                      | Iir_Predefined_Ieee_Numeric_Std_Rot_Left_Sgn_Nat;
               P1 : constant U32 := Expr_Binary
                 (Cx.B, (if Is_Left then Bin_Shl else Bin_Shr), A1, N_Sh, T1, Span);
               P2 : constant U32 := Expr_Binary
                 (Cx.B, (if Is_Left then Bin_Shr else Bin_Shl), A1_B, Inv_N, T1, Span);
            begin
               return Expr_Binary (Cx.B, Bin_Or, P1, P2, T1, Span);
            end;

         --  std_match -> wildcard equality (==?)
         when Iir_Predefined_Ieee_Numeric_Std_Match_Log
           | Iir_Predefined_Ieee_Numeric_Std_Match_Uns
           | Iir_Predefined_Ieee_Numeric_Std_Match_Sgn
           | Iir_Predefined_Ieee_Numeric_Std_Match_Slv
           | Iir_Predefined_Ieee_Numeric_Std_Match_Suv =>
            A1 := Emit_Expr (Cx, Syn_Inst, Arg1);
            A2 := Emit_Expr (Cx, Syn_Inst, Arg2);
            declare
               W : constant U32 := U32'Max
                 (Type_Width (Cx.B, Expr_Type (Cx.B, A1)),
                  Type_Width (Cx.B, Expr_Type (Cx.B, A2)));
            begin
               return Emit_Binary_With_Width
                 (Cx.B, Bin_Weq, A1, A2, False, True, W, Make_Bool_Ty (Cx.B), Span);
            end;

         --  std_logic_1164 conversion functions (to_stdlogicvector, to_bit, to_01, to_x01, ...)
         when Iir_Predefined_Ieee_1164_To_Bit
           | Iir_Predefined_Ieee_1164_To_Bitvector
           | Iir_Predefined_Ieee_1164_To_Stdulogic
           | Iir_Predefined_Ieee_1164_To_Stdlogicvector_Bv
           | Iir_Predefined_Ieee_1164_To_Stdlogicvector_Suv
           | Iir_Predefined_Ieee_1164_To_Stdulogicvector_Bv
           | Iir_Predefined_Ieee_1164_To_Stdulogicvector_Slv
           | Iir_Predefined_Ieee_1164_To_X01_Slv
           | Iir_Predefined_Ieee_1164_To_X01_Suv
           | Iir_Predefined_Ieee_1164_To_X01_Log
           | Iir_Predefined_Ieee_1164_To_X01_Bv_Slv
           | Iir_Predefined_Ieee_1164_To_X01_Bv_Suv
           | Iir_Predefined_Ieee_1164_To_X01_Bit_Log
           | Iir_Predefined_Ieee_1164_To_X01Z_Slv
           | Iir_Predefined_Ieee_1164_To_X01Z_Suv
           | Iir_Predefined_Ieee_1164_To_X01Z_Log
           | Iir_Predefined_Ieee_1164_To_X01Z_Bv_Slv
           | Iir_Predefined_Ieee_1164_To_X01Z_Bv_Suv
           | Iir_Predefined_Ieee_1164_To_X01Z_Bit_Log
           | Iir_Predefined_Ieee_1164_To_UX01_Slv
           | Iir_Predefined_Ieee_1164_To_UX01_Suv
           | Iir_Predefined_Ieee_1164_To_UX01_Log
           | Iir_Predefined_Ieee_1164_To_UX01_Bv_Slv
           | Iir_Predefined_Ieee_1164_To_UX01_Bv_Suv
           | Iir_Predefined_Ieee_1164_To_UX01_Bit_Log
           | Iir_Predefined_Ieee_1164_To_01_Log_Log
           | Iir_Predefined_Ieee_1164_To_01_Slv_Log
           | Iir_Predefined_Ieee_Numeric_Std_To_01_Uns
           | Iir_Predefined_Ieee_Numeric_Std_To_01_Sgn
           | Iir_Predefined_Ieee_Numeric_Std_To_X01_Uns
           | Iir_Predefined_Ieee_Numeric_Std_To_X01_Sgn
           | Iir_Predefined_Ieee_Numeric_Std_To_X01Z_Uns
           | Iir_Predefined_Ieee_Numeric_Std_To_X01Z_Sgn
           | Iir_Predefined_Ieee_Numeric_Std_To_UX01_Uns
           | Iir_Predefined_Ieee_Numeric_Std_To_UX01_Sgn =>
            A1 := Emit_Expr (Cx, Syn_Inst, Arg1);
            declare
               T1 : constant U32 := Expr_Type (Cx.B, A1);
               W  : constant U32 := Type_Width (Cx.B, T1);
               Fs : constant Boolean :=
                 Def not in Iir_Predefined_Ieee_1164_To_Bit
                          | Iir_Predefined_Ieee_1164_To_Bitvector;
               Sgn : constant Boolean :=
                 Def in Iir_Predefined_Ieee_Numeric_Std_To_01_Sgn
                      | Iir_Predefined_Ieee_Numeric_Std_To_X01_Sgn
                      | Iir_Predefined_Ieee_Numeric_Std_To_X01Z_Sgn
                      | Iir_Predefined_Ieee_Numeric_Std_To_UX01_Sgn;
               Dst : constant U32 := Make_Bits_Type (Cx.B, W, Sgn, Fs);
            begin
               return Coerce_Expr (Cx.B, A1, Dst, Span);
            end;

         --  min / max
         when Iir_Predefined_Integer_Minimum
           | Iir_Predefined_Enum_Minimum
           | Iir_Predefined_Ieee_Numeric_Std_Min_Uns_Uns
           | Iir_Predefined_Ieee_Numeric_Std_Min_Uns_Nat
           | Iir_Predefined_Ieee_Numeric_Std_Min_Nat_Uns
           | Iir_Predefined_Ieee_Numeric_Std_Min_Sgn_Sgn
           | Iir_Predefined_Ieee_Numeric_Std_Min_Sgn_Int
           | Iir_Predefined_Ieee_Numeric_Std_Min_Int_Sgn
           | Iir_Predefined_Integer_Maximum
           | Iir_Predefined_Enum_Maximum
           | Iir_Predefined_Ieee_Numeric_Std_Max_Uns_Uns
           | Iir_Predefined_Ieee_Numeric_Std_Max_Uns_Nat
           | Iir_Predefined_Ieee_Numeric_Std_Max_Nat_Uns
           | Iir_Predefined_Ieee_Numeric_Std_Max_Sgn_Sgn
           | Iir_Predefined_Ieee_Numeric_Std_Max_Sgn_Int
           | Iir_Predefined_Ieee_Numeric_Std_Max_Int_Sgn =>
            A1 := Emit_Expr (Cx, Syn_Inst, Arg1);
            A2 := Emit_Expr (Cx, Syn_Inst, Arg2);
            declare
               Is_Min : constant Boolean :=
                 Def in Iir_Predefined_Integer_Minimum
                      | Iir_Predefined_Enum_Minimum
                      | Iir_Predefined_Ieee_Numeric_Std_Min_Uns_Uns
                      | Iir_Predefined_Ieee_Numeric_Std_Min_Uns_Nat
                      | Iir_Predefined_Ieee_Numeric_Std_Min_Nat_Uns
                      | Iir_Predefined_Ieee_Numeric_Std_Min_Sgn_Sgn
                      | Iir_Predefined_Ieee_Numeric_Std_Min_Sgn_Int
                      | Iir_Predefined_Ieee_Numeric_Std_Min_Int_Sgn;
               W : constant U32 := U32'Max
                 (Type_Width (Cx.B, Expr_Type (Cx.B, A1)),
                  Type_Width (Cx.B, Expr_Type (Cx.B, A2)));
               Sgn : constant Boolean :=
                 Type_Is_Signed (Cx.B, Expr_Type (Cx.B, A1)) /= 0
                 or else Type_Is_Signed (Cx.B, Expr_Type (Cx.B, A2)) /= 0;
               Fs : constant Boolean :=
                 Type_Is_Four_State (Cx.B, Expr_Type (Cx.B, A1)) /= 0
                 or else Type_Is_Four_State (Cx.B, Expr_Type (Cx.B, A2)) /= 0;
               Op_Ty : constant U32 := Make_Bits_Type (Cx.B, W, Sgn, Fs);
               C1 : constant U32 := Coerce_Expr (Cx.B, A1, Op_Ty, Span);
               C2 : constant U32 := Coerce_Expr (Cx.B, A2, Op_Ty, Span);
               Cmp : constant U32 := Expr_Binary
                 (Cx.B, (if Is_Min then Bin_Lt else Bin_Gt),
                  C1, C2, Make_Bool_Ty (Cx.B), Span);
               C1_B : constant U32 := Coerce_Expr (Cx.B, Emit_Expr (Cx, Syn_Inst, Arg1), Op_Ty, Span);
               C2_B : constant U32 := Coerce_Expr (Cx.B, Emit_Expr (Cx, Syn_Inst, Arg2), Op_Ty, Span);
            begin
               return Expr_Cond (Cx.B, Cmp, C1_B, C2_B, Op_Ty, Span);
            end;

         --  is_x -> always false in 2-state/synthesis or unsupported
         when Iir_Predefined_Ieee_1164_Is_X_Slv
           | Iir_Predefined_Ieee_1164_Is_X_Log
           | Iir_Predefined_Ieee_Numeric_Std_Is_X_Uns
           | Iir_Predefined_Ieee_Numeric_Std_Is_X_Sgn =>
            return Expr_Const_U64 (Cx.B, 0, Make_Bool_Ty (Cx.B), Span);

         when others =>
            Handled := False;
            return No_Idx;
      end case;
   end Emit_Predefined_Call;

   ---------------------------------------------------------------------------
   --  Expression emitter
   ---------------------------------------------------------------------------

   function Emit_Name_Ref
     (Cx       : Mod_Ctx_Acc;
      Syn_Inst : Synth_Instance_Acc;
      Ent      : Node;
      Span     : Sc_Span) return U32
   is
      Loc_I : Natural;
      Vt    : Valtyp;
   begin
      if Ent = Null_Node then
         return Expr_Const_U64 (Cx.B, 0, Make_Logic_Ty (Cx.B), Span);
      end if;

      --  Enumeration literal (`'0'`, `'1'`, `true`, `S_IDLE`, ...)
      if Get_Kind (Ent) = Iir_Kind_Enumeration_Literal then
         declare
            Base : constant Node := Get_Base_Type (Get_Type (Ent));
            Pos  : constant Natural := Natural (Get_Enum_Pos (Ent));
         begin
            if Base = Vhdl.Ieee.Std_Logic_1164.Std_Ulogic_Type then
               declare
                  Vb, Xb, Zb : Natural;
                  V : Bit_Vec (0 .. 0);
                  X : Bit_Vec (0 .. 0);
                  Z : Bit_Vec (0 .. 0);
               begin
                  Logic_Pos_To_Bits (Ghdl_U8 (Pos), Vb, Xb, Zb);
                  V (0) := Vb; X (0) := Xb; Z (0) := Zb;
                  return Emit_Const_From_Bits (Cx.B, V, X, Z, Make_Logic_Ty (Cx.B), Span);
               end;
            elsif Base = Vhdl.Std_Package.Boolean_Type_Definition
              or else Base = Vhdl.Std_Package.Bit_Type_Definition
            then
               return Expr_Const_U64 (Cx.B, U64 (Pos), Make_Bool_Ty (Cx.B), Span);
            else
               declare
                  T  : constant Type_Acc := Get_Ast_Type_Acc (Syn_Inst, Get_Type (Ent));
                  Ty : constant U32 := Emit_Type (Cx.B, T, Get_Type (Ent), Span);
               begin
                  return Expr_Const_U64 (Cx.B, U64 (Pos), Ty, Span);
               end;
            end if;
         end;
      end if;

      --  Lexical local (process variable, for-loop iterator, subprogram param/var)
      Loc_I := Find_Local (Cx, Ent);
      if Loc_I /= 0 then
         if Cx.Locals (Loc_I).Var_Idx /= No_Idx then
            return Expr_Ref (Cx.B, Cx.Locals (Loc_I).Var_Idx, Cx.Locals (Loc_I).Ty_Idx, Span);
         elsif Cx.Locals (Loc_I).Has_Const then
            return Expr_Const_U64
              (Cx.B, U64 (Cx.Locals (Loc_I).Const_Val), Cx.Locals (Loc_I).Ty_Idx, Span);
         end if;
      end if;

      --  Object alias: emit the aliased target expression directly.
      if Get_Kind (Ent) = Iir_Kind_Object_Alias_Declaration then
         return Emit_Expr (Cx, Syn_Inst, Get_Name (Ent));
      end if;

      --  Elaborated signal, port, constant, generic, or package constant.
      begin
         Vt := Get_Value (Syn_Inst, Ent);
      exception
         when others =>
            Vt := No_Valtyp;
      end;
      if Vt /= No_Valtyp and then Vt.Val /= null then
         if Vt.Val.Kind = Value_Signal then
            declare
               Si : constant Natural := Find_Sig (Cx, Vt.Val.S);
            begin
               if Si /= 0 then
                  return Expr_Ref (Cx.B, Cx.Sigs (Si).Var_Idx, Cx.Sigs (Si).Ty_Idx, Span);
               end if;
            end;
         elsif Is_Static (Vt.Val) then
            declare
               Mt : constant Memtyp := Get_Memtyp (Vt);
               Ast : constant Node := Get_Type (Ent);
               Ty  : constant U32 := Emit_Type (Cx.B, Mt.Typ, Ast, Span);
            begin
               return Emit_Memtyp_Const (Cx.B, Mt, Ast, Ty, Span);
            end;
         end if;
      end if;

      return Expr_Const_U64 (Cx.B, 0, Make_Logic_Ty (Cx.B), Span);
   end Emit_Name_Ref;

   function Emit_Expr
     (Cx       : Mod_Ctx_Acc;
      Syn_Inst : Synth_Instance_Acc;
      E        : Node;
      Exp_Typ  : Type_Acc := null;
      Exp_Ast  : Node := Null_Node) return U32
   is
      Span : constant Sc_Span := Node_Span (E);
   begin
      if E = Null_Node then
         return Expr_Const_U64 (Cx.B, 0, Make_Logic_Ty (Cx.B), Zero_Span);
      end if;

      case Get_Kind (E) is
         when Iir_Kind_Integer_Literal =>
            declare
               V   : constant Int64 := Get_Value (E);
               T   : Type_Acc := Exp_Typ;
               Ast : Node := (if Exp_Ast /= Null_Node then Exp_Ast else Get_Type (E));
               Ty  : U32;
            begin
               if T /= null and then T.Kind in Type_All_Discrete | Type_Vector then
                  Ty := Emit_Type (Cx.B, T, Ast, Span);
               else
                  Ty := Make_Bits_Type (Cx.B, 32, True, False);
               end if;
               declare
                  W : constant Natural := Natural (Type_Width (Cx.B, Ty));
                  Vb : Bit_Vec (0 .. W - 1) := (others => 0);
                  Xb : Bit_Vec (0 .. W - 1) := (others => 0);
                  Zb : Bit_Vec (0 .. W - 1) := (others => 0);
                  function To_U64 is new Ada.Unchecked_Conversion (Int64, Unsigned_64);
                  Uv : constant Unsigned_64 := To_U64 (V);
               begin
                  for I in 0 .. W - 1 loop
                     if I < 64 then
                        Vb (I) := Natural (Shift_Right (Uv, I) and 1);
                     elsif V < 0 then
                        Vb (I) := 1;
                     end if;
                  end loop;
                  return Emit_Const_From_Bits (Cx.B, Vb, Xb, Zb, Ty, Span);
               end;
            end;

         when Iir_Kind_Enumeration_Literal
           | Iir_Kind_Character_Literal =>
            declare
               Ent : constant Node :=
                 (if Get_Kind (E) = Iir_Kind_Character_Literal then
                     Get_Named_Entity (E)
                  else E);
            begin
               return Emit_Name_Ref (Cx, Syn_Inst, Ent, Span);
            end;

         when Iir_Kind_String_Literal8 =>
            declare
               Len  : constant Natural := Natural (Get_String_Length (E));
               S_Id : constant String8_Id := Get_String8_Id (E);
               Ast  : constant Node :=
                 (if Exp_Ast /= Null_Node then Exp_Ast else Get_Type (E));
               Base : constant Node :=
                 (if Ast /= Null_Node then Get_Base_Type (Ast) else Null_Node);
               Is_Bit : constant Boolean :=
                 Base = Vhdl.Std_Package.Bit_Vector_Type_Definition;
               Is_Sgn : constant Boolean := Is_Signed_Vector_Ast (Ast);
               Ty   : constant U32 := Make_Bits_Type
                 (Cx.B, U32 (Natural'Max (1, Len)), Is_Sgn, not Is_Bit,
                  Has_Packed => Len > 0, Left => I32 (Len - 1), Right => 0);
            begin
               if Len = 0 then
                  return Expr_Const_U64 (Cx.B, 0, Ty, Span);
               end if;
               declare
                  V : Bit_Vec (0 .. Len - 1) := (others => 0);
                  X : Bit_Vec (0 .. Len - 1) := (others => 0);
                  Z : Bit_Vec (0 .. Len - 1) := (others => 0);
               begin
                  for I in 1 .. Len loop
                     declare
                        Pos : constant Ghdl_U8 :=
                          Ghdl_U8 (Str_Table.Element_String8 (S_Id, Pos32 (I)));
                        Bit_Idx : constant Natural := Len - I;
                        Vb, Xb, Zb : Natural;
                     begin
                        if Is_Bit then
                           V (Bit_Idx) := (if Pos /= 0 then 1 else 0);
                        else
                           Logic_Pos_To_Bits (Pos, Vb, Xb, Zb);
                           V (Bit_Idx) := Vb;
                           X (Bit_Idx) := Xb;
                           Z (Bit_Idx) := Zb;
                        end if;
                     end;
                  end loop;
                  return Emit_Const_From_Bits (Cx.B, V, X, Z, Ty, Span);
               end;
            end;

         when Iir_Kind_Floating_Point_Literal =>
            declare
               U : constant U32 := Emit_Construct (Cx.B, "type", "floating type", Span);
            begin
               return Expr_Unsupported (Cx.B, U, Make_Bits_Type (Cx.B, 32, True, False), Span);
            end;

         when Iir_Kind_Physical_Int_Literal
           | Iir_Kind_Physical_Fp_Literal =>
            declare
               U : constant U32 := Emit_Construct (Cx.B, "type", "physical type", Span);
            begin
               return Expr_Unsupported (Cx.B, U, Make_Bits_Type (Cx.B, 32, True, False), Span);
            end;

         when Iir_Kind_Simple_Name
           | Iir_Kind_Selected_Name =>
            return Emit_Name_Ref (Cx, Syn_Inst, Get_Named_Entity (E), Span);

         when Iir_Kind_Parenthesis_Expression =>
            return Emit_Expr (Cx, Syn_Inst, Get_Expression (E), Exp_Typ, Exp_Ast);

         when Iir_Kind_Qualified_Expression =>
            declare
               Q_Ast : constant Node := Get_Type (E);
               Q_Typ : constant Type_Acc := Get_Ast_Type_Acc (Syn_Inst, Q_Ast);
            begin
               return Emit_Expr (Cx, Syn_Inst, Get_Expression (E), Q_Typ, Q_Ast);
            end;

         when Iir_Kind_Type_Conversion =>
            declare
               Dst_Ast : constant Node := Get_Type (E);
               Src_E   : constant Node := Get_Expression (E);
               Src_Idx : constant U32 := Emit_Expr (Cx, Syn_Inst, Src_E);
               Src_Ty  : constant U32 := Expr_Type (Cx.B, Src_Idx);
               Dst_Typ : constant Type_Acc := Get_Ast_Type_Acc (Syn_Inst, Dst_Ast);
               Dst_Ty  : U32;
            begin
               if Dst_Typ /= null and then Is_Bounded_Type (Dst_Typ) then
                  Dst_Ty := Emit_Type (Cx.B, Dst_Typ, Dst_Ast, Span);
               else
                  --  Unconstrained vector conversion: e.g. std_logic_vector(u), unsigned(v), signed(v)
                  declare
                     W   : constant U32 := Type_Width (Cx.B, Src_Ty);
                     Sgn : constant Boolean := Is_Signed_Vector_Ast (Dst_Ast);
                     Fs  : constant Boolean :=
                       Get_Base_Type (Dst_Ast) /= Vhdl.Std_Package.Bit_Vector_Type_Definition;
                  begin
                     Dst_Ty := Make_Bits_Type (Cx.B, W, Sgn, Fs, True, I32 (W - 1), 0);
                  end;
               end if;
               return Coerce_Expr (Cx.B, Src_Idx, Dst_Ty, Span);
            end;

         when Iir_Kind_Aggregate =>
            return Emit_Aggregate (Cx, Syn_Inst, E, Exp_Typ, Exp_Ast);

         when Iir_Kind_Simple_Aggregate =>
            declare
               L   : constant Iir_Flist := Get_Simple_Aggregate_List (E);
               Cnt : constant Natural := Natural (Get_Nbr_Elements (L));
               T   : Type_Acc := Exp_Typ;
               Ast : Node := (if Exp_Ast /= Null_Node then Exp_Ast else Get_Type (E));
               Ty  : U32;
            begin
               if T = null or else not Is_Bounded_Type (T) then
                  T := Get_Ast_Type_Acc (Syn_Inst, Ast);
               end if;
               if Cnt = 0 then
                  Ty := (if T /= null then Emit_Type (Cx.B, T, Ast, Span)
                         else Make_Logic_Ty (Cx.B));
                  return Expr_Const_U64 (Cx.B, 0, Ty, Span);
               end if;
               declare
                  Items : aliased U32_Array (0 .. Cnt - 1);
                  El_T  : constant Type_Acc :=
                    (if T /= null and then T.Kind in Type_Vector | Type_Array
                     then T.Arr_El else null);
                  El_Ast : constant Node :=
                    (if Ast /= Null_Node
                       and then Get_Kind (Get_Base_Type (Ast)) = Iir_Kind_Array_Type_Definition
                     then Get_Element_Subtype (Get_Base_Type (Ast))
                     else Null_Node);
                  El_Ty : constant U32 :=
                    (if El_T /= null then Emit_Type (Cx.B, El_T, El_Ast, Span)
                     else Make_Logic_Ty (Cx.B));
                  Is_Vec : constant Boolean :=
                    T = null or else T.Kind = Type_Vector;
               begin
                  for I in 0 .. Cnt - 1 loop
                     Items (I) := Coerce_Expr
                       (Cx.B,
                        Emit_Expr (Cx, Syn_Inst, Get_Nth_Element (L, I), El_T, El_Ast),
                        El_Ty, Span);
                  end loop;
                  if T /= null then
                     Ty := Emit_Type (Cx.B, T, Ast, Span);
                  else
                     Ty := Make_Bits_Type
                       (Cx.B, U32 (Cnt) * Type_Width (Cx.B, El_Ty),
                        Is_Signed_Vector_Ast (Ast),
                        Type_Is_Four_State (Cx.B, El_Ty) /= 0,
                        True, I32 (Cnt) - 1, 0);
                  end if;
                  if Is_Vec then
                     return Expr_Concat (Cx.B, Items (0)'Address, U32 (Cnt), Ty, Span);
                  else
                     return Expr_Pattern (Cx.B, Items (0)'Address, U32 (Cnt), Ty, Span);
                  end if;
               end;
            end;

         when Iir_Kind_Selected_Element =>
            declare
               Pfx   : constant Node := Get_Prefix (E);
               Pfx_T : constant Type_Acc := Resolve_Expr_Type (Cx, Syn_Inst, Pfx);
               Base  : constant U32 := Emit_Expr (Cx, Syn_Inst, Pfx);
               El    : constant Node := Get_Named_Entity (E);
               Pos   : constant Natural := Natural (Get_Element_Position (El));
               F_Typ : constant Type_Acc :=
                 (if Pfx_T /= null and then Pfx_T.Kind = Type_Record
                    and then Iir_Index32 (Pos + 1) <= Pfx_T.Rec.Len
                  then Pfx_T.Rec.E (Iir_Index32 (Pos + 1)).Typ
                  else Get_Ast_Type_Acc (Syn_Inst, Get_Type (El)));
               F_Ty  : constant U32 := Emit_Type (Cx.B, F_Typ, Get_Type (El), Span);
            begin
               return Expr_Field (Cx.B, Base, U32 (Pos), F_Ty, Span);
            end;

         when Iir_Kind_Indexed_Name =>
            declare
               Pfx   : constant Node := Get_Prefix (E);
               Cur_T : Type_Acc := Resolve_Expr_Type (Cx, Syn_Inst, Pfx);
               Cur_E : U32 := Emit_Expr (Cx, Syn_Inst, Pfx);
               Cur_Ast : Node := Get_Type (Pfx);
               Idxs  : constant Iir_Flist := Get_Index_List (E);
            begin
               for I in 0 .. Get_Nbr_Elements (Idxs) - 1 loop
                  declare
                     Idx_N  : constant Node := Get_Nth_Element (Idxs, I);
                     Idx_E  : constant U32 := Emit_Expr (Cx, Syn_Inst, Idx_N);
                     B_Left : I32 := 0;
                     B_Right : I32 := 0;
                     El_T   : Type_Acc := null;
                     El_Ast : Node := Null_Node;
                     El_Ty  : U32;
                  begin
                     if Cur_T /= null and then Cur_T.Kind in Type_Vector | Type_Array then
                        B_Left := I32 (Cur_T.Abound.Left);
                        B_Right := I32 (Cur_T.Abound.Right);
                        El_T := Cur_T.Arr_El;
                     end if;
                     if Cur_Ast /= Null_Node
                       and then Get_Kind (Get_Base_Type (Cur_Ast)) =
                                  Iir_Kind_Array_Type_Definition
                     then
                        El_Ast := Get_Element_Subtype (Get_Base_Type (Cur_Ast));
                     end if;
                     El_Ty := Emit_Type (Cx.B, El_T, El_Ast, Span);
                     Cur_E := Expr_Index
                       (Cx.B, Cur_E, Idx_E, B_Left, B_Right, 1, El_Ty, Span);
                     Cur_T := El_T;
                     Cur_Ast := El_Ast;
                  end;
               end loop;
               return Cur_E;
            end;

         when Iir_Kind_Slice_Name =>
            declare
               Pfx   : constant Node := Get_Prefix (E);
               Pfx_T : constant Type_Acc := Resolve_Expr_Type (Cx, Syn_Inst, Pfx);
               Base  : constant U32 := Emit_Expr (Cx, Syn_Inst, Pfx);
               Rng   : constant Node := Get_Suffix (E);
               B_Left  : constant I32 :=
                 (if Pfx_T /= null and then Pfx_T.Kind in Type_Vector | Type_Array
                  then I32 (Pfx_T.Abound.Left) else 0);
               B_Right : constant I32 :=
                 (if Pfx_T /= null and then Pfx_T.Kind in Type_Vector | Type_Array
                  then I32 (Pfx_T.Abound.Right) else 0);
               L_Ok, R_Ok : Boolean := False;
               Lv, Rv : Int64 := 0;
               Dir    : Direction_Type := Dir_Downto;
            begin
               if Get_Kind (Rng) = Iir_Kind_Range_Expression then
                  Dir := Get_Direction (Rng);
                  Eval_Static_Int (Cx, Syn_Inst, Get_Left_Limit (Rng), L_Ok, Lv);
                  Eval_Static_Int (Cx, Syn_Inst, Get_Right_Limit (Rng), R_Ok, Rv);
               else
                  declare
                     Dr : Discrete_Range_Type;
                  begin
                     Elab.Vhdl_Types.Synth_Discrete_Range (Syn_Inst, Rng, Dr);
                     L_Ok := True; R_Ok := True;
                     Lv := Dr.Left; Rv := Dr.Right; Dir := Dr.Dir;
                  exception
                     when others =>
                        L_Ok := False; R_Ok := False;
                  end;
               end if;

               if L_Ok and then R_Ok then
                  declare
                     W : constant Int64 :=
                       (if Dir = Dir_To then Rv - Lv + 1 else Lv - Rv + 1);
                     Res_T  : constant Type_Acc := Resolve_Expr_Type (Cx, Syn_Inst, E);
                     Res_Ty : U32;
                  begin
                     if W <= 0 then
                        return Expr_Const_U64 (Cx.B, 0, Make_Logic_Ty (Cx.B), Span);
                     end if;
                     if Res_T /= null then
                        Res_Ty := Emit_Type (Cx.B, Res_T, Get_Type (E), Span);
                     else
                        Res_Ty := Make_Bits_Type
                          (Cx.B, U32 (W),
                           Is_Signed_Vector_Ast (Get_Type (E)),
                           Type_Is_Four_State (Cx.B, Expr_Type (Cx.B, Base)) /= 0,
                           True, I32 (Lv), I32 (Rv));
                     end if;
                     return Expr_Range
                       (Cx.B, Base, I64 (Lv), I64 (Rv), B_Left, B_Right, 1, Res_Ty, Span);
                  end;
               else
                  --  Dynamic slice with constant width (e.g. `v(i*8 + 7 downto i*8)` -> Part).
                  declare
                     L_E : constant Node := Get_Left_Limit (Rng);
                     R_E : constant Node := Get_Right_Limit (Rng);
                     W_Guess : U32 := 1;
                     Start_E : U32;
                     Pdir    : int;
                     Res_Ty  : U32;

                     procedure Extract_Linear
                       (N      : Node;
                        Depth  : Natural;
                        Ok     : out Boolean;
                        Base_N : out Node;
                        Scale  : out Int64;
                        Off    : out Int64)
                     is
                        Sv : Int64;
                        S_Ok : Boolean;
                     begin
                        Ok := False; Base_N := Null_Node; Scale := 0; Off := 0;
                        if N = Null_Node or else Depth > 8 then
                           return;
                        end if;
                        Eval_Static_Int (Cx, Syn_Inst, N, S_Ok, Sv);
                        if S_Ok then
                           Ok := True; Base_N := Null_Node; Scale := 0; Off := Sv;
                           return;
                        end if;
                        case Get_Kind (N) is
                           when Iir_Kind_Parenthesis_Expression =>
                              Extract_Linear (Get_Expression (N), Depth + 1, Ok, Base_N, Scale, Off);
                           when Iir_Kind_Simple_Name =>
                              declare
                                 Ent : constant Node := Get_Named_Entity (N);
                                 Loc : constant Natural := Find_Local (Cx, Ent);
                              begin
                                 if Loc /= 0 and then Cx.Locals (Loc).Last_Expr /= Null_Node then
                                    Extract_Linear
                                      (Cx.Locals (Loc).Last_Expr, Depth + 1,
                                       Ok, Base_N, Scale, Off);
                                    if Ok then
                                       return;
                                    end if;
                                 end if;
                                 Ok := True; Base_N := Ent; Scale := 1; Off := 0;
                              end;
                           when Iir_Kind_Addition_Operator
                             | Iir_Kind_Substraction_Operator =>
                              declare
                                 Is_Sub : constant Boolean :=
                                   Get_Kind (N) = Iir_Kind_Substraction_Operator;
                                 L1_Ok, R1_Ok : Boolean;
                                 B1, B2 : Node;
                                 S1, S2, O1, O2 : Int64;
                              begin
                                 Extract_Linear (Get_Left (N), Depth + 1, L1_Ok, B1, S1, O1);
                                 Extract_Linear (Get_Right (N), Depth + 1, R1_Ok, B2, S2, O2);
                                 if L1_Ok and then R1_Ok then
                                    if Is_Sub then
                                       S2 := -S2; O2 := -O2;
                                    end if;
                                    if B1 = Null_Node then
                                       Ok := True; Base_N := B2; Scale := S2; Off := O1 + O2;
                                    elsif B2 = Null_Node then
                                       Ok := True; Base_N := B1; Scale := S1; Off := O1 + O2;
                                    elsif B1 = B2 then
                                       Ok := True; Base_N := B1; Scale := S1 + S2; Off := O1 + O2;
                                    end if;
                                 end if;
                              end;
                           when Iir_Kind_Multiplication_Operator =>
                              declare
                                 L1_Ok, R1_Ok : Boolean;
                                 B1, B2 : Node;
                                 S1, S2, O1, O2 : Int64;
                              begin
                                 Extract_Linear (Get_Left (N), Depth + 1, L1_Ok, B1, S1, O1);
                                 Extract_Linear (Get_Right (N), Depth + 1, R1_Ok, B2, S2, O2);
                                 if L1_Ok and then R1_Ok then
                                    if B1 = Null_Node then
                                       Ok := True; Base_N := B2; Scale := O1 * S2; Off := O1 * O2;
                                    elsif B2 = Null_Node then
                                       Ok := True; Base_N := B1; Scale := O2 * S1; Off := O2 * O1;
                                    end if;
                                 end if;
                              end;
                           when others =>
                              null;
                        end case;
                     end Extract_Linear;

                     L_Lin, R_Lin : Boolean;
                     Bl, Br       : Node;
                     Sl, Sr, Ol, Or_V : Int64;
                  begin
                     Extract_Linear (L_E, 0, L_Lin, Bl, Sl, Ol);
                     Extract_Linear (R_E, 0, R_Lin, Br, Sr, Or_V);
                     if L_Lin and then R_Lin and then Bl = Br and then Sl = Sr then
                        declare
                           Diff : constant Int64 :=
                             (if Dir = Dir_Downto then Ol - Or_V + 1 else Or_V - Ol + 1);
                        begin
                           if Diff > 0 then
                              W_Guess := U32 (Diff);
                           end if;
                        end;
                     elsif Exp_Typ /= null and then Exp_Typ.W > 0 then
                        W_Guess := U32 (Exp_Typ.W);
                     end if;
                     if Dir = Dir_Downto then
                        Start_E := Emit_Expr (Cx, Syn_Inst, R_E);
                        Pdir := Part_Up;
                     else
                        Start_E := Emit_Expr (Cx, Syn_Inst, L_E);
                        Pdir := Part_Up;
                     end if;
                     Res_Ty := Make_Bits_Type
                       (Cx.B, W_Guess,
                        Is_Signed_Vector_Ast (Get_Type (E)),
                        Type_Is_Four_State (Cx.B, Expr_Type (Cx.B, Base)) /= 0);
                     return Expr_Part
                       (Cx.B, Base, Start_E, W_Guess, Pdir, B_Left, B_Right, 1, Res_Ty, Span);
                  end;
               end if;
            end;

         --  Concatenation (`&`)
         when Iir_Kind_Concatenation_Operator =>
            declare
               L_N : constant Node := Get_Left (E);
               R_N : constant Node := Get_Right (E);
               L_T : constant Type_Acc := Resolve_Expr_Type (Cx, Syn_Inst, L_N);
               R_T : constant Type_Acc := Resolve_Expr_Type (Cx, Syn_Inst, R_N);
               L_Empty : constant Boolean :=
                 L_T /= null and then L_T.Kind in Type_Vector | Type_Array
                 and then L_T.Abound.Len = 0;
               R_Empty : constant Boolean :=
                 R_T /= null and then R_T.Kind in Type_Vector | Type_Array
                 and then R_T.Abound.Len = 0;
            begin
               if L_Empty and then R_Empty then
                  return Expr_Const_U64 (Cx.B, 0, Make_Logic_Ty (Cx.B), Span);
               elsif L_Empty then
                  return Emit_Expr (Cx, Syn_Inst, R_N, Exp_Typ, Exp_Ast);
               elsif R_Empty then
                  return Emit_Expr (Cx, Syn_Inst, L_N, Exp_Typ, Exp_Ast);
               end if;
               declare
                  Le : constant U32 := Emit_Expr (Cx, Syn_Inst, L_N);
                  Re : constant U32 := Emit_Expr (Cx, Syn_Inst, R_N);
                  Lw : constant U32 := Type_Width (Cx.B, Expr_Type (Cx.B, Le));
                  Rw : constant U32 := Type_Width (Cx.B, Expr_Type (Cx.B, Re));
                  Fs : constant Boolean :=
                    Type_Is_Four_State (Cx.B, Expr_Type (Cx.B, Le)) /= 0
                    or else Type_Is_Four_State (Cx.B, Expr_Type (Cx.B, Re)) /= 0;
                  Sgn : constant Boolean := Is_Signed_Vector_Ast (Get_Type (E));
                  Res_Ty : constant U32 :=
                    Make_Bits_Type (Cx.B, Lw + Rw, Sgn, Fs, True, I32 (Lw + Rw - 1), 0);
                  Items : aliased U32_Array (0 .. 1) := (0 => Le, 1 => Re);
               begin
                  return Expr_Concat (Cx.B, Items (0)'Address, 2, Res_Ty, Span);
               end;
            end;

         --  Unary operators
         when Iir_Kind_Identity_Operator =>
            return Emit_Expr (Cx, Syn_Inst, Get_Operand (E), Exp_Typ, Exp_Ast);

         when Iir_Kind_Negation_Operator =>
            declare
               A  : constant U32 := Emit_Expr (Cx, Syn_Inst, Get_Operand (E));
               Ty : constant U32 := Expr_Type (Cx.B, A);
            begin
               return Expr_Unary (Cx.B, Un_Neg, A, Ty, Span);
            end;

         when Iir_Kind_Absolute_Operator =>
            declare
               Op_N : constant Node := Get_Operand (E);
               A1   : constant U32 := Emit_Expr (Cx, Syn_Inst, Op_N);
               Ty   : constant U32 := Expr_Type (Cx.B, A1);
               Z    : constant U32 := Expr_Const_U64 (Cx.B, 0, Ty, Span);
               Lt   : constant U32 := Expr_Binary (Cx.B, Bin_Lt, A1, Z, Make_Bool_Ty (Cx.B), Span);
               Neg  : constant U32 := Expr_Unary (Cx.B, Un_Neg, Emit_Expr (Cx, Syn_Inst, Op_N), Ty, Span);
               A2   : constant U32 := Emit_Expr (Cx, Syn_Inst, Op_N);
            begin
               return Expr_Cond (Cx.B, Lt, Neg, A2, Ty, Span);
            end;

         when Iir_Kind_Not_Operator =>
            declare
               A  : constant U32 := Emit_Expr (Cx, Syn_Inst, Get_Operand (E));
               Ty : constant U32 := Expr_Type (Cx.B, A);
            begin
               return Expr_Unary (Cx.B, Un_Not, A, Ty, Span);
            end;

         when Iir_Kind_Condition_Operator
           | Iir_Kind_Implicit_Condition_Operator =>
            --  VHDL-2008 `?? expr` (explicit or implicit): converts std_logic/bit to boolean.
            declare
               A  : constant U32 := Emit_Expr (Cx, Syn_Inst, Get_Operand (E));
               Ty : constant U32 := Expr_Type (Cx.B, A);
               One : constant U32 := Expr_Const_U64 (Cx.B, 1, Ty, Span);
            begin
               return Expr_Binary (Cx.B, Bin_Eq, A, One, Make_Bool_Ty (Cx.B), Span);
            end;

         when Iir_Kind_Reduction_And_Operator
           | Iir_Kind_Reduction_Or_Operator
           | Iir_Kind_Reduction_Xor_Operator
           | Iir_Kind_Reduction_Nand_Operator
           | Iir_Kind_Reduction_Nor_Operator
           | Iir_Kind_Reduction_Xnor_Operator =>
            declare
               A  : constant U32 := Emit_Expr (Cx, Syn_Inst, Get_Operand (E));
               Fs : constant Boolean := Type_Is_Four_State (Cx.B, Expr_Type (Cx.B, A)) /= 0;
               Ty : constant U32 := Make_Bits_Type (Cx.B, 1, False, Fs);
               Op : constant int :=
                 (case Get_Kind (E) is
                     when Iir_Kind_Reduction_And_Operator  => Un_And_R,
                     when Iir_Kind_Reduction_Or_Operator   => Un_Or_R,
                     when Iir_Kind_Reduction_Xor_Operator  => Un_Xor_R,
                     when Iir_Kind_Reduction_Nand_Operator => Un_Nand_R,
                     when Iir_Kind_Reduction_Nor_Operator  => Un_Nor_R,
                     when others                           => Un_Xnor_R);
            begin
               return Expr_Unary (Cx.B, Op, A, Ty, Span);
            end;

         --  Binary logical / bitwise operators
         when Iir_Kind_And_Operator
           | Iir_Kind_Or_Operator
           | Iir_Kind_Xor_Operator
           | Iir_Kind_Xnor_Operator
           | Iir_Kind_Nand_Operator
           | Iir_Kind_Nor_Operator =>
            declare
               A   : constant U32 := Emit_Expr (Cx, Syn_Inst, Get_Left (E));
               R   : constant U32 := Emit_Expr (Cx, Syn_Inst, Get_Right (E));
               Wa  : constant U32 := Type_Width (Cx.B, Expr_Type (Cx.B, A));
               Wr  : constant U32 := Type_Width (Cx.B, Expr_Type (Cx.B, R));
               W   : constant U32 := U32'Max (Wa, Wr);
               Fs  : constant Boolean :=
                 Type_Is_Four_State (Cx.B, Expr_Type (Cx.B, A)) /= 0
                 or else Type_Is_Four_State (Cx.B, Expr_Type (Cx.B, R)) /= 0;
               Sgn : constant Boolean := Is_Signed_Vector_Ast (Get_Type (E));
               Res_Ty : constant U32 :=
                 Make_Bits_Type (Cx.B, W, Sgn, Fs, W > 1, I32 (W - 1), 0);
               --  Handle VHDL-2008 scalar-vector logical ops by replicating the 1-bit side.
               Ac  : U32 := A;
               Rc  : U32 := R;
               Op  : int;
               Need_Inv : Boolean := False;
            begin
               if Wa = 1 and then Wr > 1 then
                  Ac := Expr_Repl (Cx.B, Wr, A, Res_Ty, Span);
               else
                  Ac := Coerce_Expr (Cx.B, A, Res_Ty, Span);
               end if;
               if Wr = 1 and then Wa > 1 then
                  Rc := Expr_Repl (Cx.B, Wa, R, Res_Ty, Span);
               else
                  Rc := Coerce_Expr (Cx.B, R, Res_Ty, Span);
               end if;
               case Get_Kind (E) is
                  when Iir_Kind_And_Operator  => Op := Bin_And;
                  when Iir_Kind_Or_Operator   => Op := Bin_Or;
                  when Iir_Kind_Xor_Operator  => Op := Bin_Xor;
                  when Iir_Kind_Xnor_Operator => Op := Bin_Xnor;
                  when Iir_Kind_Nand_Operator => Op := Bin_And; Need_Inv := True;
                  when others                 => Op := Bin_Or;  Need_Inv := True;
               end case;
               declare
                  Res : constant U32 := Expr_Binary (Cx.B, Op, Ac, Rc, Res_Ty, Span);
               begin
                  if Need_Inv then
                     return Expr_Unary (Cx.B, Un_Not, Res, Res_Ty, Span);
                  end if;
                  return Res;
               end;
            end;

         --  Binary arithmetic operators
         when Iir_Kind_Addition_Operator
           | Iir_Kind_Substraction_Operator
           | Iir_Kind_Multiplication_Operator
           | Iir_Kind_Division_Operator
           | Iir_Kind_Modulus_Operator
           | Iir_Kind_Remainder_Operator
           | Iir_Kind_Exponentiation_Operator =>
            declare
               --  If statically evaluable integer expression, fold directly.
               S_Ok : Boolean := False;
               S_V  : Int64 := 0;
            begin
               if Get_Base_Type (Get_Type (E)) = Vhdl.Std_Package.Integer_Type_Definition
                 or else Get_Base_Type (Get_Type (E)) =
                           Vhdl.Std_Package.Universal_Integer_Type_Definition
               then
                  Eval_Static_Int (Cx, Syn_Inst, E, S_Ok, S_V);
                  if S_Ok then
                     declare
                        T  : constant Type_Acc :=
                          (if Exp_Typ /= null then Exp_Typ
                           else Get_Ast_Type_Acc (Syn_Inst, Get_Type (E)));
                        Ty : constant U32 :=
                          (if T /= null then Emit_Type (Cx.B, T, Get_Type (E), Span)
                           else Make_Bits_Type (Cx.B, 32, True, False));
                        W  : constant Natural := Natural (Type_Width (Cx.B, Ty));
                        Vb : Bit_Vec (0 .. W - 1) := (others => 0);
                        Xb : Bit_Vec (0 .. W - 1) := (others => 0);
                        Zb : Bit_Vec (0 .. W - 1) := (others => 0);
                        function To_U64 is new Ada.Unchecked_Conversion (Int64, Unsigned_64);
                        Uv : constant Unsigned_64 := To_U64 (S_V);
                     begin
                        for I in 0 .. W - 1 loop
                           if I < 64 then
                              Vb (I) := Natural (Shift_Right (Uv, I) and 1);
                           elsif S_V < 0 then
                              Vb (I) := 1;
                           end if;
                        end loop;
                        return Emit_Const_From_Bits (Cx.B, Vb, Xb, Zb, Ty, Span);
                     end;
                  end if;
               end if;
            end;

            declare
               L_N : constant Node := Get_Left (E);
               R_N : constant Node := Get_Right (E);
               L_T : constant Type_Acc := Resolve_Expr_Type (Cx, Syn_Inst, L_N);
               R_T : constant Type_Acc := Resolve_Expr_Type (Cx, Syn_Inst, R_N);
               L_Vec : constant Boolean := L_T /= null and then L_T.Kind = Type_Vector;
               R_Vec : constant Boolean := R_T /= null and then R_T.Kind = Type_Vector;
               A   : constant U32 :=
                 (if not L_Vec and then R_Vec then
                     Emit_Expr (Cx, Syn_Inst, L_N, R_T, Get_Type (R_N))
                  else Emit_Expr (Cx, Syn_Inst, L_N));
               R   : constant U32 :=
                 (if L_Vec and then not R_Vec then
                     Emit_Expr (Cx, Syn_Inst, R_N, L_T, Get_Type (L_N))
                  else Emit_Expr (Cx, Syn_Inst, R_N));
               Ta  : constant U32 := Expr_Type (Cx.B, A);
               Tr  : constant U32 := Expr_Type (Cx.B, R);
               Wa  : constant U32 := Type_Width (Cx.B, Ta);
               Wr  : constant U32 := Type_Width (Cx.B, Tr);
               Sgn : constant Boolean :=
                 Is_Signed_Vector_Ast (Get_Type (E))
                 or else (Type_Is_Signed (Cx.B, Ta) /= 0
                          and then Type_Is_Signed (Cx.B, Tr) /= 0);
               Fs  : constant Boolean :=
                 Type_Is_Four_State (Cx.B, Ta) /= 0
                 or else Type_Is_Four_State (Cx.B, Tr) /= 0;
               Res_W : U32 := U32'Max (Wa, Wr);
               Res_Ty : U32;
               Op : int;
            begin
               if Get_Kind (E) = Iir_Kind_Multiplication_Operator
                 and then Get_Kind (Get_Base_Type (Get_Type (E))) =
                            Iir_Kind_Array_Type_Definition
               then
                  --  IEEE numeric_std `*` produces length(L) + length(R) bits.
                  Res_W := Wa + Wr;
               end if;
               Res_Ty := Make_Bits_Type
                 (Cx.B, Res_W, Sgn, Fs, Res_W > 1, I32 (Res_W - 1), 0);
               case Get_Kind (E) is
                  when Iir_Kind_Addition_Operator       => Op := Bin_Add;
                  when Iir_Kind_Substraction_Operator   => Op := Bin_Sub;
                  when Iir_Kind_Multiplication_Operator => Op := Bin_Mul;
                  when Iir_Kind_Division_Operator       => Op := Bin_Div;
                  when Iir_Kind_Modulus_Operator | Iir_Kind_Remainder_Operator =>
                     Op := Bin_Mod;
                  when others => Op := Bin_Pow;
               end case;
               if Op = Bin_Pow then
                  return Expr_Binary
                    (Cx.B, Bin_Pow, Coerce_Expr (Cx.B, A, Res_Ty, Span), R, Res_Ty, Span);
               end if;
               return Emit_Binary_With_Width
                 (Cx.B, Op, A, R, Sgn, Fs, Res_W, Res_Ty, Span);
            end;

         --  Relational & matching relational operators
         when Iir_Kind_Equality_Operator
           | Iir_Kind_Inequality_Operator
           | Iir_Kind_Less_Than_Operator
           | Iir_Kind_Less_Than_Or_Equal_Operator
           | Iir_Kind_Greater_Than_Operator
           | Iir_Kind_Greater_Than_Or_Equal_Operator
           | Iir_Kind_Match_Equality_Operator
           | Iir_Kind_Match_Inequality_Operator
           | Iir_Kind_Match_Less_Than_Operator
           | Iir_Kind_Match_Less_Than_Or_Equal_Operator
           | Iir_Kind_Match_Greater_Than_Operator
           | Iir_Kind_Match_Greater_Than_Or_Equal_Operator =>
            declare
               L_N : constant Node := Get_Left (E);
               R_N : constant Node := Get_Right (E);
               L_T : constant Type_Acc := Resolve_Expr_Type (Cx, Syn_Inst, L_N);
               R_T : constant Type_Acc := Resolve_Expr_Type (Cx, Syn_Inst, R_N);
               Is_Match : constant Boolean := Get_Kind (E) in
                   Iir_Kind_Match_Equality_Operator
                 | Iir_Kind_Match_Inequality_Operator
                 | Iir_Kind_Match_Less_Than_Operator
                 | Iir_Kind_Match_Less_Than_Or_Equal_Operator
                 | Iir_Kind_Match_Greater_Than_Operator
                 | Iir_Kind_Match_Greater_Than_Or_Equal_Operator;
               Res_Ty : constant U32 :=
                 (if Is_Match and then Get_Base_Type (Get_Type (E)) =
                       Vhdl.Ieee.Std_Logic_1164.Std_Ulogic_Type
                  then Make_Logic_Ty (Cx.B)
                  else Make_Bool_Ty (Cx.B));
               Op : constant int :=
                 (case Get_Kind (E) is
                     when Iir_Kind_Equality_Operator              => Bin_Eq,
                     when Iir_Kind_Inequality_Operator            => Bin_Ne,
                     when Iir_Kind_Less_Than_Operator
                        | Iir_Kind_Match_Less_Than_Operator       => Bin_Lt,
                     when Iir_Kind_Less_Than_Or_Equal_Operator
                        | Iir_Kind_Match_Less_Than_Or_Equal_Operator => Bin_Le,
                     when Iir_Kind_Greater_Than_Operator
                        | Iir_Kind_Match_Greater_Than_Operator    => Bin_Gt,
                     when Iir_Kind_Greater_Than_Or_Equal_Operator
                        | Iir_Kind_Match_Greater_Than_Or_Equal_Operator => Bin_Ge,
                     when Iir_Kind_Match_Equality_Operator        => Bin_Weq,
                     when others                                  => Bin_Wne);
            begin
               --  Record / unpacked Array equality: expand leaf-by-leaf into packed comparisons.
               if L_T /= null and then L_T.Kind in Type_Record | Type_Array then
                  declare
                     Is_Ne   : constant Boolean := Op in Bin_Ne | Bin_Wne;
                     Join_Op : constant int := (if Is_Ne then Bin_Lor else Bin_Land);
                     type Step_Rec is record
                        Is_Field : Boolean;
                        Pos      : U32;
                        Idx_Val  : Int64;
                        B_L, B_R : I32;
                        Ty       : U32;
                     end record;
                     type Step_Arr is array (0 .. 15) of Step_Rec;
                     Steps : Step_Arr;

                     function Emit_With_Path
                       (Side_N   : Node;
                        Other_T  : Type_Acc;
                        Other_A  : Node;
                        Depth    : Natural) return U32
                     is
                        Cur : U32 := Emit_Expr (Cx, Syn_Inst, Side_N, Other_T, Other_A);
                     begin
                        for D in 0 .. Depth - 1 loop
                           if Steps (D).Is_Field then
                              Cur := Expr_Field (Cx.B, Cur, Steps (D).Pos, Steps (D).Ty, Span);
                           else
                              declare
                                 Ity : constant U32 := Make_Bits_Type (Cx.B, 32, True, False);
                                 function To_U64 is new Ada.Unchecked_Conversion (Int64, U64);
                                 Ie  : constant U32 :=
                                   Expr_Const_U64 (Cx.B, To_U64 (Steps (D).Idx_Val), Ity, Span);
                              begin
                                 Cur := Expr_Index
                                   (Cx.B, Cur, Ie, Steps (D).B_L, Steps (D).B_R, 1,
                                    Steps (D).Ty, Span);
                              end;
                           end if;
                        end loop;
                        return Cur;
                     end Emit_With_Path;

                     function Compare_Leaves
                       (T     : Type_Acc;
                        Ast   : Node;
                        Depth : Natural) return U32
                     is
                        Acc : U32 := No_Idx;
                     begin
                        if T.Kind = Type_Record and then Depth < Steps'Length then
                           declare
                              Base_R : constant Node := Get_Base_Type (Ast);
                              Els    : constant Iir_Flist :=
                                Get_Elements_Declaration_List (Base_R);
                              N_F    : constant Natural := Natural (T.Rec.Len);
                           begin
                              for I in 0 .. N_F - 1 loop
                                 declare
                                    El_N : constant Node := Get_Nth_Element (Els, I);
                                    Ft   : constant Type_Acc := T.Rec.E (Iir_Index32 (I + 1)).Typ;
                                    Fa   : constant Node := Get_Type (El_N);
                                    Fty  : constant U32 := Emit_Type (Cx.B, Ft, Fa, Span);
                                    Sub  : U32;
                                 begin
                                    Steps (Depth) :=
                                      (Is_Field => True, Pos => U32 (I), Idx_Val => 0,
                                       B_L => 0, B_R => 0, Ty => Fty);
                                    Sub := Compare_Leaves (Ft, Fa, Depth + 1);
                                    if Acc = No_Idx then
                                       Acc := Sub;
                                    else
                                       Acc := Expr_Binary (Cx.B, Join_Op, Acc, Sub, Res_Ty, Span);
                                    end if;
                                 end;
                              end loop;
                           end;
                           if Acc = No_Idx then
                              return Expr_Const_U64 (Cx.B, (if Is_Ne then 0 else 1), Res_Ty, Span);
                           end if;
                           return Acc;
                        elsif T.Kind = Type_Array and then Depth < Steps'Length then
                           declare
                              Len    : constant Natural := Natural (T.Abound.Len);
                              Base_A : constant Node :=
                                (if Ast /= Null_Node then Get_Base_Type (Ast) else Null_Node);
                              El_Ast : constant Node :=
                                (if Base_A /= Null_Node
                                   and then Get_Kind (Base_A) = Iir_Kind_Array_Type_Definition
                                 then Get_Element_Subtype (Base_A)
                                 else Null_Node);
                              El_Ty  : constant U32 := Emit_Type (Cx.B, T.Arr_El, El_Ast, Span);
                              B_L    : constant I32 := I32 (T.Abound.Left);
                              B_R    : constant I32 := I32 (T.Abound.Right);
                           begin
                              for I in 0 .. Len - 1 loop
                                 declare
                                    Idx_V : constant Int64 :=
                                      (if T.Abound.Dir = Dir_To then Int64 (B_L) + Int64 (I)
                                       else Int64 (B_L) - Int64 (I));
                                    Sub   : U32;
                                 begin
                                    Steps (Depth) :=
                                      (Is_Field => False, Pos => 0, Idx_Val => Idx_V,
                                       B_L => B_L, B_R => B_R, Ty => El_Ty);
                                    Sub := Compare_Leaves (T.Arr_El, El_Ast, Depth + 1);
                                    if Acc = No_Idx then
                                       Acc := Sub;
                                    else
                                       Acc := Expr_Binary (Cx.B, Join_Op, Acc, Sub, Res_Ty, Span);
                                    end if;
                                 end;
                              end loop;
                           end;
                           if Acc = No_Idx then
                              return Expr_Const_U64 (Cx.B, (if Is_Ne then 0 else 1), Res_Ty, Span);
                           end if;
                           return Acc;
                        else
                           declare
                              La  : constant U32 := Emit_With_Path (L_N, R_T, Get_Type (R_N), Depth);
                              Ra  : constant U32 := Emit_With_Path (R_N, L_T, Get_Type (L_N), Depth);
                              Lty : constant U32 := Expr_Type (Cx.B, La);
                              Rty : constant U32 := Expr_Type (Cx.B, Ra);
                              W   : constant U32 :=
                                U32'Max (Type_Width (Cx.B, Lty), Type_Width (Cx.B, Rty));
                              Sgn : constant Boolean :=
                                Type_Is_Signed (Cx.B, Lty) /= 0
                                and then Type_Is_Signed (Cx.B, Rty) /= 0;
                              Fs  : constant Boolean :=
                                Type_Is_Four_State (Cx.B, Lty) /= 0
                                or else Type_Is_Four_State (Cx.B, Rty) /= 0;
                           begin
                              return Emit_Binary_With_Width
                                (Cx.B, Op, La, Ra, Sgn, Fs, W, Res_Ty, Span);
                           end;
                        end if;
                     end Compare_Leaves;
                  begin
                     return Compare_Leaves (L_T, Get_Type (L_N), 0);
                  end;
               end if;

               declare
                  A   : constant U32 := Emit_Expr (Cx, Syn_Inst, L_N, R_T, Get_Type (R_N));
                  R   : constant U32 := Emit_Expr (Cx, Syn_Inst, R_N, L_T, Get_Type (L_N));
                  Ta  : constant U32 := Expr_Type (Cx.B, A);
                  Tr  : constant U32 := Expr_Type (Cx.B, R);
                  Wa  : constant U32 := Type_Width (Cx.B, Ta);
                  Wr  : constant U32 := Type_Width (Cx.B, Tr);
                  W   : constant U32 := U32'Max (Wa, Wr);
                  Sgn : constant Boolean :=
                    Type_Is_Signed (Cx.B, Ta) /= 0
                    and then Type_Is_Signed (Cx.B, Tr) /= 0;
                  Fs  : constant Boolean :=
                    Type_Is_Four_State (Cx.B, Ta) /= 0
                    or else Type_Is_Four_State (Cx.B, Tr) /= 0;
               begin
                  return Emit_Binary_With_Width (Cx.B, Op, A, R, Sgn, Fs, W, Res_Ty, Span);
               end;
            end;

         --  Shift / rotate operators (sll, srl, sla, sra, rol, ror)
         when Iir_Kind_Sll_Operator
           | Iir_Kind_Srl_Operator
           | Iir_Kind_Sla_Operator
           | Iir_Kind_Sra_Operator
           | Iir_Kind_Rol_Operator
           | Iir_Kind_Ror_Operator =>
            declare
               A  : constant U32 := Emit_Expr (Cx, Syn_Inst, Get_Left (E));
               R  : constant U32 := Emit_Expr (Cx, Syn_Inst, Get_Right (E));
               Ta : constant U32 := Expr_Type (Cx.B, A);
               Op : constant int :=
                 (case Get_Kind (E) is
                     when Iir_Kind_Sll_Operator => Bin_Shl,
                     when Iir_Kind_Srl_Operator => Bin_Shr,
                     when Iir_Kind_Sla_Operator => Bin_Ashl,
                     when Iir_Kind_Sra_Operator => Bin_Ashr,
                     when others => Bin_Shl);
            begin
               if Get_Kind (E) in Iir_Kind_Rol_Operator | Iir_Kind_Ror_Operator then
                  declare
                     W     : constant U32 := Type_Width (Cx.B, Ta);
                     Sh_Ty : constant U32 := Make_Bits_Type (Cx.B, 32, False, False);
                     N_Sh  : constant U32 := Expr_Binary
                       (Cx.B, Bin_Mod, Coerce_Expr (Cx.B, R, Sh_Ty, Span),
                        Expr_Const_U64 (Cx.B, U64 (W), Sh_Ty, Span), Sh_Ty, Span);
                     A_B   : constant U32 := Emit_Expr (Cx, Syn_Inst, Get_Left (E));
                     R_B   : constant U32 := Emit_Expr (Cx, Syn_Inst, Get_Right (E));
                     N_Sh_B : constant U32 := Expr_Binary
                       (Cx.B, Bin_Mod, Coerce_Expr (Cx.B, R_B, Sh_Ty, Span),
                        Expr_Const_U64 (Cx.B, U64 (W), Sh_Ty, Span), Sh_Ty, Span);
                     Inv_N : constant U32 := Expr_Binary
                       (Cx.B, Bin_Sub, Expr_Const_U64 (Cx.B, U64 (W), Sh_Ty, Span),
                        N_Sh_B, Sh_Ty, Span);
                     Is_L  : constant Boolean := Get_Kind (E) = Iir_Kind_Rol_Operator;
                     P1    : constant U32 := Expr_Binary
                       (Cx.B, (if Is_L then Bin_Shl else Bin_Shr), A, N_Sh, Ta, Span);
                     P2    : constant U32 := Expr_Binary
                       (Cx.B, (if Is_L then Bin_Shr else Bin_Shl), A_B, Inv_N, Ta, Span);
                  begin
                     return Expr_Binary (Cx.B, Bin_Or, P1, P2, Ta, Span);
                  end;
               end if;
               return Expr_Binary (Cx.B, Op, A, R, Ta, Span);
            end;

         --  Attributes evaluating to constants ('length, 'left, 'right, 'high, 'low, 'pos, 'val)
         when Iir_Kind_Length_Array_Attribute
           | Iir_Kind_Left_Array_Attribute
           | Iir_Kind_Right_Array_Attribute
           | Iir_Kind_High_Array_Attribute
           | Iir_Kind_Low_Array_Attribute
           | Iir_Kind_Left_Type_Attribute
           | Iir_Kind_Right_Type_Attribute
           | Iir_Kind_High_Type_Attribute
           | Iir_Kind_Low_Type_Attribute =>
            declare
               Ok : Boolean;
               V  : Int64;
               Ty : constant U32 := Make_Bits_Type (Cx.B, 32, True, False);
            begin
               Eval_Static_Int (Cx, Syn_Inst, E, Ok, V);
               if Ok then
                  declare
                     function To_U64 is new Ada.Unchecked_Conversion (Int64, U64);
                  begin
                     return Expr_Const_U64 (Cx.B, To_U64 (V), Ty, Span);
                  end;
               end if;
               return Expr_Const_U64 (Cx.B, 0, Ty, Span);
            end;

         when Iir_Kind_Pos_Attribute
           | Iir_Kind_Val_Attribute =>
            declare
               P   : constant U32 := Emit_Expr (Cx, Syn_Inst, Get_Parameter (E));
               T   : constant Type_Acc := Get_Ast_Type_Acc (Syn_Inst, Get_Type (E));
               Ty  : constant U32 :=
                 (if T /= null then Emit_Type (Cx.B, T, Get_Type (E), Span)
                  else Make_Bits_Type (Cx.B, 32, True, False));
            begin
               return Coerce_Expr (Cx.B, P, Ty, Span);
            end;

         --  Function call (predefined / IEEE or user-defined VHDL function)
         when Iir_Kind_Function_Call =>
            declare
               Imp : Node;
               Def : Iir_Predefined_Functions;
               Handled : Boolean := False;
               Res : U32;
            begin
               Imp := Get_Implementation (E);
               Def := (if Imp /= Null_Node then Get_Implicit_Definition (Imp)
                       else Iir_Predefined_None);
               if Def /= Iir_Predefined_None then
                  Res := Emit_Predefined_Call
                    (Cx, Syn_Inst, E, Def, Exp_Typ, Exp_Ast, Handled);
                  if Handled then
                     return Res;
                  end if;
               end if;

               --  User-defined function call: monomorphize into Module.subs.
               declare
                  Arg_Exprs     : aliased U32_Array (0 .. Max_Sub_Args - 1) := (others => No_Idx);
                  Arg_Typs      : Type_Acc_Arr := (others => null);
                  Arg_Has_Const : Bool_Arr := (others => False);
                  Arg_Consts    : Int64_Arr := (others => 0);
                  Formal_Tys    : U32_Array (0 .. Max_Sub_Args - 1) := (others => No_Idx);
                  Formal_Dirs   : Int_Array (0 .. Max_Sub_Args - 1) := (others => Dir_In);
                  Inters        : array (1 .. Max_Sub_Args) of Node := (others => Null_Node);
                  N_Args        : Natural := 0;
                  Inter         : Node := Get_Interface_Declaration_Chain (Imp);
                  Assoc         : Node := Get_Parameter_Association_Chain (E);
                  Assoc_Inter   : Node := Inter;
                  Sub_Idx       : U32;
                  Ret_Ty        : U32;
               begin
                  while Inter /= Null_Node and then N_Args < Max_Sub_Args loop
                     N_Args := N_Args + 1;
                     Inters (N_Args) := Inter;
                     Inter := Get_Chain (Inter);
                  end loop;

                  while Assoc /= Null_Node loop
                     declare
                        F_Node : constant Node := Get_Association_Interface (Assoc, Assoc_Inter);
                        Idx    : Natural := 0;
                     begin
                        for K in 1 .. N_Args loop
                           if Inters (K) = F_Node then
                              Idx := K;
                              exit;
                           end if;
                        end loop;
                        if Idx > 0 and then Get_Kind (Assoc) /= Iir_Kind_Association_Element_Open then
                           declare
                              Act  : constant Node := Get_Actual (Assoc);
                              I_N  : constant Node := Inters (Idx);
                              Atp  : Type_Acc := Resolve_Expr_Type (Cx, Syn_Inst, Act);
                              Ae   : U32;
                              C_Ok : Boolean := False;
                              C_V  : Int64 := 0;
                           begin
                              if Atp = null then
                                 Atp := Get_Ast_Type_Acc (Syn_Inst, Get_Type (I_N));
                              end if;
                              if Get_Kind (Get_Base_Type (Get_Type (I_N))) in
                                Iir_Kind_Integer_Type_Definition
                                | Iir_Kind_Enumeration_Type_Definition
                              then
                                 Eval_Static_Int (Cx, Syn_Inst, Act, C_Ok, C_V);
                                 Arg_Has_Const (Idx) := C_Ok;
                                 Arg_Consts (Idx) := C_V;
                              end if;
                              Ae := Emit_Expr (Cx, Syn_Inst, Act, Atp, Get_Type (I_N));
                              if Atp = null or else not Is_Bounded_Type (Atp) then
                                 declare
                                    Aw : constant Uns32 :=
                                      Uns32 (Type_Width (Cx.B, Expr_Type (Cx.B, Ae)));
                                    Bnd : constant Bound_Type :=
                                      (Dir => Dir_Downto, Left => Int32 (Aw) - 1,
                                       Right => 0, Len => Aw);
                                    El_T : constant Type_Acc :=
                                      (if Type_Is_Four_State (Cx.B, Expr_Type (Cx.B, Ae)) /= 0
                                       then Logic_Type else Bit_Type);
                                 begin
                                    Atp := Create_Vector_Type (Bnd, True, El_T);
                                 end;
                              end if;
                              Arg_Typs (Idx) := Atp;
                              Arg_Exprs (Idx - 1) := Ae;
                           end;
                        end if;
                     end;
                     Next_Association_Interface (Assoc, Assoc_Inter);
                  end loop;

                  --  Fill any defaulted/open formal parameters.
                  for K in 1 .. N_Args loop
                     if Arg_Exprs (K - 1) = No_Idx then
                        declare
                           I_N : constant Node := Inters (K);
                           Atp : constant Type_Acc := Get_Ast_Type_Acc (Syn_Inst, Get_Type (I_N));
                           Def_E : constant Node := Get_Default_Value (I_N);
                           C_Ok  : Boolean := False;
                           C_V   : Int64 := 0;
                        begin
                           Arg_Typs (K) := Atp;
                           if Def_E /= Null_Node then
                              Eval_Static_Int (Cx, Syn_Inst, Def_E, C_Ok, C_V);
                              Arg_Has_Const (K) := C_Ok;
                              Arg_Consts (K) := C_V;
                              Arg_Exprs (K - 1) :=
                                Emit_Expr (Cx, Syn_Inst, Def_E, Atp, Get_Type (I_N));
                           else
                              Arg_Exprs (K - 1) := Expr_Const_U64
                                (Cx.B, 0, Emit_Type (Cx.B, Atp, Get_Type (I_N), Span), Span);
                           end if;
                        end;
                     end if;
                  end loop;

                  if Find_Or_Emit_Sub
                    (Cx, Syn_Inst, Imp, Arg_Typs, Arg_Has_Const, Arg_Consts,
                     N_Args, Exp_Typ, Sub_Idx, Ret_Ty, Formal_Tys, Formal_Dirs)
                  then
                     for K in 0 .. N_Args - 1 loop
                        if Formal_Dirs (K) = Dir_In and then Formal_Tys (K) /= No_Idx then
                           Arg_Exprs (K) := Coerce_Expr (Cx.B, Arg_Exprs (K), Formal_Tys (K), Span);
                        end if;
                     end loop;
                     return Expr_Call
                       (Cx.B, Sub_Idx,
                        (if N_Args > 0 then Arg_Exprs (0)'Address else System.Null_Address),
                        U32 (N_Args), Ret_Ty, Span);
                  end if;

                  declare
                     U : constant U32 := Emit_Construct
                       (Cx.B, "declaration", "impure or foreign subprogram", Span);
                     Ty : constant U32 :=
                       (if Exp_Typ /= null then Emit_Type (Cx.B, Exp_Typ, Exp_Ast, Span)
                        else Make_Logic_Ty (Cx.B));
                  begin
                     return Expr_Unsupported (Cx.B, U, Ty, Span);
                  end;
               end;
            end;

         when Iir_Kind_Allocator_By_Expression
           | Iir_Kind_Allocator_By_Subtype =>
            declare
               U : constant U32 := Emit_Construct (Cx.B, "expression", "allocator", Span);
            begin
               return Expr_Unsupported (Cx.B, U, Make_Bits_Type (Cx.B, 32, False, False), Span);
            end;

         when others =>
            declare
               Kname : constant String := To_Lower (Iir_Kind'Image (Get_Kind (E)));
               U : constant U32 := Emit_Construct (Cx.B, "expression", Kname, Span);
               Ty : constant U32 :=
                 (if Exp_Typ /= null then Emit_Type (Cx.B, Exp_Typ, Exp_Ast, Span)
                  else Make_Logic_Ty (Cx.B));
            begin
               return Expr_Unsupported (Cx.B, U, Ty, Span);
            end;
      end case;
   end Emit_Expr;

   ---------------------------------------------------------------------------
   --  Waveform & conditional/selected expression helpers
   ---------------------------------------------------------------------------

   function Emit_Waveform
     (Cx       : Mod_Ctx_Acc;
      Syn_Inst : Synth_Instance_Acc;
      Wf_Chain : Node;
      Exp_Typ  : Type_Acc;
      Exp_Ast  : Node;
      Span     : Sc_Span) return U32
   is
      Wf : constant Node := Wf_Chain;
   begin
      if Wf = Null_Node then
         return Expr_Const_U64 (Cx.B, 0, Emit_Type (Cx.B, Exp_Typ, Exp_Ast, Span), Span);
      end if;
      --  Record ignored `after <time>` delay clause if present.
      if Get_Time (Wf) /= Null_Node then
         declare
            U : constant U32 := Emit_Construct (Cx.B, "statement", "after delay", Node_Span (Wf));
            pragma Unreferenced (U);
         begin
            null;
         end;
      end if;
      if Get_Kind (Wf) = Iir_Kind_Unaffected_Waveform then
         return No_Idx;
      end if;
      return Emit_Expr (Cx, Syn_Inst, Get_We_Value (Wf), Exp_Typ, Exp_Ast);
   end Emit_Waveform;

   --  Emit target LHS expression (handles aggregate LHS `(a, b) <= expr` as Concat).
   function Emit_Target
     (Cx       : Mod_Ctx_Acc;
      Syn_Inst : Synth_Instance_Acc;
      Tgt      : Node;
      Tgt_Typ  : out Type_Acc;
      Tgt_Ast  : out Node) return U32
   is
   begin
      Tgt_Ast := Get_Type (Tgt);
      Tgt_Typ := Resolve_Expr_Type (Cx, Syn_Inst, Tgt);
      if Get_Kind (Tgt) = Iir_Kind_Aggregate then
         --  Target aggregate `(a, b) <= rhs` -> Concat of targets.
         declare
            Ch    : Node := Get_Association_Choices_Chain (Tgt);
            Items : aliased U32_Array (0 .. 255);
            Cnt   : Natural := 0;
            Tot_W : U32 := 0;
            Fs    : Boolean := False;
            Span  : constant Sc_Span := Node_Span (Tgt);
         begin
            while Ch /= Null_Node and then Cnt < Items'Length loop
               declare
                  Sub_T : Type_Acc;
                  Sub_A : Node;
                  E     : constant U32 :=
                    Emit_Target (Cx, Syn_Inst, Get_Associated_Expr (Ch), Sub_T, Sub_A);
                  Ety   : constant U32 := Expr_Type (Cx.B, E);
               begin
                  Items (Cnt) := E;
                  Cnt := Cnt + 1;
                  Tot_W := Tot_W + Type_Width (Cx.B, Ety);
                  if Type_Is_Four_State (Cx.B, Ety) /= 0 then
                     Fs := True;
                  end if;
               end;
               Ch := Get_Chain (Ch);
            end loop;
            declare
               Ty : constant U32 := Make_Bits_Type
                 (Cx.B, U32'Max (1, Tot_W), False, Fs, Tot_W > 1, I32 (Tot_W - 1), 0);
            begin
               return Expr_Concat (Cx.B, Items (0)'Address, U32 (Cnt), Ty, Span);
            end;
         end;
      end if;
      return Emit_Expr (Cx, Syn_Inst, Tgt, Tgt_Typ, Tgt_Ast);
   end Emit_Target;

   ---------------------------------------------------------------------------
   --  Sequential statement emitter
   ---------------------------------------------------------------------------

   function Emit_Stmt_Chain
     (Cx       : Mod_Ctx_Acc;
      Syn_Inst : Synth_Instance_Acc;
      First    : Node;
      Span     : Sc_Span) return U32
   is
      Items : aliased U32_Array (0 .. 4095);
      Cnt   : Natural := 0;
      S     : Node := First;
   begin
      while S /= Null_Node loop
         declare
            Em : constant U32 := Emit_Stmt (Cx, Syn_Inst, S);
         begin
            if Em /= No_Idx and then Cnt < Items'Length then
               Items (Cnt) := Em;
               Cnt := Cnt + 1;
            end if;
         end;
         S := Get_Chain (S);
      end loop;
      if Cnt = 0 then
         return Stmt_Empty (Cx.B, Span);
      elsif Cnt = 1 then
         return Items (0);
      else
         return Stmt_Block (Cx.B, Items (0)'Address, U32 (Cnt), Span);
      end if;
   end Emit_Stmt_Chain;

   function Emit_Conditional_Waveforms_Stmt
     (Cx          : Mod_Ctx_Acc;
      Syn_Inst    : Synth_Instance_Acc;
      Target      : Node;
      Cond_Wf     : Node;
      Nonblocking : Boolean;
      Span        : Sc_Span) return U32
   is
      Cond   : constant Node := Get_Condition (Cond_Wf);
      T_Typ  : Type_Acc;
      T_Ast  : Node;
      Lhs    : constant U32 := Emit_Target (Cx, Syn_Inst, Target, T_Typ, T_Ast);
      Lhs_Ty : constant U32 := Expr_Type (Cx.B, Lhs);
      Val    : constant U32 := Emit_Waveform
        (Cx, Syn_Inst, Get_Waveform_Chain (Cond_Wf), T_Typ, T_Ast, Span);
      Then_S : U32;
      Else_S : U32 := No_Idx;
   begin
      if Val = No_Idx then
         Then_S := Stmt_Empty (Cx.B, Span);
      else
         declare
            Rhs : constant U32 := Coerce_Expr (Cx.B, Val, Lhs_Ty, Span);
            Asgn : constant U32 := Expr_Assign
              (Cx.B, Lhs, Rhs, (if Nonblocking then 1 else 0), -1, Lhs_Ty, Span);
         begin
            Then_S := Stmt_Expr (Cx.B, Asgn, Span);
         end;
      end if;

      if Cond = Null_Node then
         return Then_S;
      end if;

      if Get_Chain (Cond_Wf) /= Null_Node then
         Else_S := Emit_Conditional_Waveforms_Stmt
           (Cx, Syn_Inst, Target, Get_Chain (Cond_Wf), Nonblocking, Span);
      end if;

      declare
         C_E : constant U32 := Emit_Expr (Cx, Syn_Inst, Cond);
      begin
         return Stmt_If (Cx.B, C_E, Then_S, Else_S, Check_None, Span);
      end;
   end Emit_Conditional_Waveforms_Stmt;

   function Emit_Stmt
     (Cx       : Mod_Ctx_Acc;
      Syn_Inst : Synth_Instance_Acc;
      S        : Node) return U32
   is
      Span : constant Sc_Span := Node_Span (S);
   begin
      if S = Null_Node then
         return Stmt_Empty (Cx.B, Zero_Span);
      end if;

      case Get_Kind (S) is
         when Iir_Kind_Null_Statement =>
            return Stmt_Empty (Cx.B, Span);

         when Iir_Kind_Simple_Signal_Assignment_Statement =>
            declare
               T_Typ : Type_Acc;
               T_Ast : Node;
               Lhs   : constant U32 :=
                 Emit_Target (Cx, Syn_Inst, Get_Target (S), T_Typ, T_Ast);
               Lhs_Ty : constant U32 := Expr_Type (Cx.B, Lhs);
               Val   : constant U32 := Emit_Waveform
                 (Cx, Syn_Inst, Get_Waveform_Chain (S), T_Typ, T_Ast, Span);
            begin
               if Val = No_Idx then
                  return Stmt_Empty (Cx.B, Span);
               end if;
               declare
                  Rhs  : constant U32 := Coerce_Expr (Cx.B, Val, Lhs_Ty, Span);
                  Asgn : constant U32 :=
                    Expr_Assign (Cx.B, Lhs, Rhs, 1, -1, Lhs_Ty, Span);
               begin
                  return Stmt_Expr (Cx.B, Asgn, Span);
               end;
            end;

         when Iir_Kind_Conditional_Signal_Assignment_Statement =>
            return Emit_Conditional_Waveforms_Stmt
              (Cx, Syn_Inst, Get_Target (S),
               Get_Conditional_Waveform_Chain (S), True, Span);

         when Iir_Kind_Variable_Assignment_Statement =>
            declare
               Tgt    : constant Node := Get_Target (S);
               Rhs_N  : constant Node := Get_Expression (S);
               T_Typ  : Type_Acc;
               T_Ast  : Node;
               Lhs    : constant U32 :=
                 Emit_Target (Cx, Syn_Inst, Tgt, T_Typ, T_Ast);
               Lhs_Ty : constant U32 := Expr_Type (Cx.B, Lhs);
               Val    : constant U32 :=
                 Emit_Expr (Cx, Syn_Inst, Rhs_N, T_Typ, T_Ast);
               Rhs    : constant U32 := Coerce_Expr (Cx.B, Val, Lhs_Ty, Span);
               Asgn   : constant U32 :=
                 Expr_Assign (Cx.B, Lhs, Rhs, 0, -1, Lhs_Ty, Span);
            begin
               if Get_Kind (Tgt) = Iir_Kind_Simple_Name then
                  declare
                     Loc : constant Natural := Find_Local (Cx, Get_Named_Entity (Tgt));
                  begin
                     if Loc /= 0 then
                        Cx.Locals (Loc).Last_Expr := Rhs_N;
                     end if;
                  end;
               end if;
               return Stmt_Expr (Cx.B, Asgn, Span);
            end;

         when Iir_Kind_Conditional_Variable_Assignment_Statement =>
            declare
               Target : constant Node := Get_Target (S);

               function Emit_Cond_Exprs (Ce : Node) return U32 is
                  Cond   : constant Node := Get_Condition (Ce);
                  T_Typ  : Type_Acc;
                  T_Ast  : Node;
                  Lhs    : constant U32 :=
                    Emit_Target (Cx, Syn_Inst, Target, T_Typ, T_Ast);
                  Lhs_Ty : constant U32 := Expr_Type (Cx.B, Lhs);
                  Val    : constant U32 :=
                    Emit_Expr (Cx, Syn_Inst, Get_Expression (Ce), T_Typ, T_Ast);
                  Rhs    : constant U32 := Coerce_Expr (Cx.B, Val, Lhs_Ty, Span);
                  Asgn   : constant U32 :=
                    Expr_Assign (Cx.B, Lhs, Rhs, 0, -1, Lhs_Ty, Span);
                  Th     : constant U32 := Stmt_Expr (Cx.B, Asgn, Span);
                  El     : U32 := No_Idx;
               begin
                  if Cond = Null_Node then
                     return Th;
                  end if;
                  if Get_Chain (Ce) /= Null_Node then
                     El := Emit_Cond_Exprs (Get_Chain (Ce));
                  end if;
                  return Stmt_If
                    (Cx.B, Emit_Expr (Cx, Syn_Inst, Cond), Th, El, Check_None, Span);
               end Emit_Cond_Exprs;
            begin
               return Emit_Cond_Exprs (Get_Conditional_Expression_Chain (S));
            end;

         when Iir_Kind_If_Statement =>
            declare
               function Emit_Elsif (Cls : Node) return U32 is
                  Cond : Node;
                  Th   : U32;
                  El   : U32 := No_Idx;
               begin
                  if Cls = Null_Node then
                     return No_Idx;
                  end if;
                  Cond := Get_Condition (Cls);
                  Th := Emit_Stmt_Chain
                    (Cx, Syn_Inst, Get_Sequential_Statement_Chain (Cls), Node_Span (Cls));
                  if Cond = Null_Node then
                     return Th;
                  end if;
                  El := Emit_Elsif (Get_Else_Clause (Cls));
                  return Stmt_If
                    (Cx.B, Emit_Expr (Cx, Syn_Inst, Cond), Th, El, Check_None, Node_Span (Cls));
               end Emit_Elsif;

               Cond_E : constant U32 := Emit_Expr (Cx, Syn_Inst, Get_Condition (S));
               Then_S : constant U32 :=
                 Emit_Stmt_Chain (Cx, Syn_Inst, Get_Sequential_Statement_Chain (S), Span);
               Else_S : constant U32 := Emit_Elsif (Get_Else_Clause (S));
            begin
               return Stmt_If (Cx.B, Cond_E, Then_S, Else_S, Check_None, Span);
            end;

         when Iir_Kind_Case_Statement =>
            declare
               Is_Match : constant Boolean := Get_Matching_Flag (S);
               Sel_N    : constant Node := Get_Expression (S);
               Sel_T    : constant Type_Acc := Resolve_Expr_Type (Cx, Syn_Inst, Sel_N);
               Sel_Ast  : constant Node := Get_Type (Sel_N);
               Sel_E    : constant U32 := Emit_Expr (Cx, Syn_Inst, Sel_N, Sel_T, Sel_Ast);
               Sel_Ty   : constant U32 := Expr_Type (Cx.B, Sel_E);
               Handle   : constant U32 := Case_Begin
                 (Cx.B, (if Is_Match then Case_X else Case_Normal),
                  Check_None, Sel_E, Span);
               Ch       : Node := Get_Case_Statement_Alternative_Chain (S);
               Matches  : aliased U32_Array (0 .. 1023);
               R_Lo     : aliased U32_Array (0 .. 255);
               R_Hi     : aliased U32_Array (0 .. 255);
               N_M, N_R : Natural := 0;
               Is_Def   : Boolean := False;
            begin
               while Ch /= Null_Node loop
                  case Get_Kind (Ch) is
                     when Iir_Kind_Choice_By_Expression =>
                        if N_M < Matches'Length then
                           declare
                              Mv : constant U32 := Emit_Expr
                                (Cx, Syn_Inst, Get_Choice_Expression (Ch), Sel_T, Sel_Ast);
                           begin
                              Matches (N_M) := Coerce_Expr (Cx.B, Mv, Sel_Ty, Node_Span (Ch));
                              N_M := N_M + 1;
                           end;
                        end if;

                     when Iir_Kind_Choice_By_Range =>
                        if N_R < R_Lo'Length then
                           declare
                              Rng : constant Node := Get_Choice_Range (Ch);
                              Lo_E, Hi_E : U32;
                           begin
                              if Get_Kind (Rng) = Iir_Kind_Range_Expression then
                                 if Get_Direction (Rng) = Dir_To then
                                    Lo_E := Emit_Expr (Cx, Syn_Inst, Get_Left_Limit (Rng), Sel_T, Sel_Ast);
                                    Hi_E := Emit_Expr (Cx, Syn_Inst, Get_Right_Limit (Rng), Sel_T, Sel_Ast);
                                 else
                                    Lo_E := Emit_Expr (Cx, Syn_Inst, Get_Right_Limit (Rng), Sel_T, Sel_Ast);
                                    Hi_E := Emit_Expr (Cx, Syn_Inst, Get_Left_Limit (Rng), Sel_T, Sel_Ast);
                                 end if;
                              else
                                 declare
                                    Dr : Discrete_Range_Type;
                                    function To_U64 is new Ada.Unchecked_Conversion (Int64, U64);
                                 begin
                                    Elab.Vhdl_Types.Synth_Discrete_Range (Syn_Inst, Rng, Dr);
                                    Lo_E := Expr_Const_U64
                                      (Cx.B, To_U64 (Int64'Min (Dr.Left, Dr.Right)), Sel_Ty, Span);
                                    Hi_E := Expr_Const_U64
                                      (Cx.B, To_U64 (Int64'Max (Dr.Left, Dr.Right)), Sel_Ty, Span);
                                 end;
                              end if;
                              R_Lo (N_R) := Coerce_Expr (Cx.B, Lo_E, Sel_Ty, Node_Span (Ch));
                              R_Hi (N_R) := Coerce_Expr (Cx.B, Hi_E, Sel_Ty, Node_Span (Ch));
                              N_R := N_R + 1;
                           end;
                        end if;

                     when Iir_Kind_Choice_By_Others =>
                        Is_Def := True;

                     when others =>
                        null;
                  end case;

                  --  Last choice in a `when A | B =>` group has Associated_Chain /= Null or Same_Alternative_Flag = False.
                  if not Get_Same_Alternative_Flag (Ch) then
                     declare
                        Body_S : constant U32 := Emit_Stmt_Chain
                          (Cx, Syn_Inst, Get_Associated_Chain (Ch), Node_Span (Ch));
                     begin
                        if Is_Def then
                           Case_Default (Cx.B, Handle, Body_S);
                        else
                           Case_Item
                             (Cx.B, Handle,
                              (if N_M > 0 then Matches (0)'Address else System.Null_Address),
                              U32 (N_M),
                              (if N_R > 0 then R_Lo (0)'Address else System.Null_Address),
                              (if N_R > 0 then R_Hi (0)'Address else System.Null_Address),
                              U32 (N_R),
                              Body_S);
                        end if;
                     end;
                     N_M := 0;
                     N_R := 0;
                     Is_Def := False;
                  end if;
                  Ch := Get_Chain (Ch);
               end loop;
               return Case_End (Cx.B, Handle);
            end;

         when Iir_Kind_For_Loop_Statement =>
            declare
               Iter : constant Node := Get_Parameter_Specification (S);
               It_Spec : constant Node := Get_Type (Iter);
               Rc   : Node := Null_Node;
               Dr   : Discrete_Range_Type;
               Have_Rng : Boolean := False;
               Dyn_Rng  : Boolean := False;
            begin
               --  Evaluate the discrete range of the for-loop iterator.
               if Get_Kind (It_Spec) in
                    Iir_Kind_Integer_Subtype_Definition
                  | Iir_Kind_Enumeration_Subtype_Definition
               then
                  Rc := Get_Range_Constraint (It_Spec);
               elsif Get_Kind (It_Spec) = Iir_Kind_Enumeration_Type_Definition then
                  declare
                     N_Lit : constant Natural :=
                       Natural (Get_Nbr_Elements (Get_Enumeration_Literal_List (It_Spec)));
                  begin
                     if N_Lit > 0 then
                        Dr := Build_Discrete_Range_Type (0, Int64 (N_Lit - 1), Dir_To);
                        Have_Rng := True;
                     end if;
                  end;
               elsif Get_Kind (It_Spec) in
                       Iir_Kind_Range_Array_Attribute
                     | Iir_Kind_Reverse_Range_Array_Attribute
                     | Iir_Kind_Range_Expression
               then
                  Rc := It_Spec;
               end if;

               if not Have_Rng and then Rc /= Null_Node then
                  case Get_Kind (Rc) is
                     when Iir_Kind_Range_Expression =>
                        declare
                           L_Ok, R_Ok : Boolean;
                           Lv, Rv : Int64;
                        begin
                           Eval_Static_Int (Cx, Syn_Inst, Get_Left_Limit (Rc), L_Ok, Lv);
                           Eval_Static_Int (Cx, Syn_Inst, Get_Right_Limit (Rc), R_Ok, Rv);
                           if L_Ok and then R_Ok then
                              Dr := Build_Discrete_Range_Type (Lv, Rv, Get_Direction (Rc));
                              Have_Rng := True;
                           else
                              Dyn_Rng := True;
                              Dr.Dir := Get_Direction (Rc);
                           end if;
                        end;
                     when Iir_Kind_Range_Array_Attribute
                       | Iir_Kind_Reverse_Range_Array_Attribute =>
                        declare
                           Pfx_T : constant Type_Acc :=
                             Resolve_Expr_Type (Cx, Syn_Inst, Get_Prefix (Rc));
                        begin
                           if Pfx_T /= null
                             and then Pfx_T.Kind in Type_Vector | Type_Array
                           then
                              if Get_Kind (Rc) = Iir_Kind_Range_Array_Attribute then
                                 Dr := Build_Discrete_Range_Type
                                   (Int64 (Pfx_T.Abound.Left),
                                    Int64 (Pfx_T.Abound.Right),
                                    Pfx_T.Abound.Dir);
                              else
                                 Dr := Build_Discrete_Range_Type
                                   (Int64 (Pfx_T.Abound.Right),
                                    Int64 (Pfx_T.Abound.Left),
                                    (if Pfx_T.Abound.Dir = Dir_To then Dir_Downto else Dir_To));
                              end if;
                              Have_Rng := True;
                           end if;
                        end;
                     when others =>
                        null;
                  end case;
               end if;
               if not Have_Rng and then not Dyn_Rng then
                  begin
                     Elab.Vhdl_Types.Synth_Discrete_Range (Syn_Inst, It_Spec, Dr);
                     Have_Rng := True;
                  exception
                     when others =>
                        Have_Rng := False;
                  end;
               end if;

               if not Have_Rng and then not Dyn_Rng then
                  declare
                     U : constant U32 := Emit_Construct (Cx.B, "statement", "unbounded loop", Span);
                  begin
                     return Stmt_Unsupported (Cx.B, U, Span);
                  end;
               end if;

               --  Empty static loop range -> empty statement.
               if Have_Rng and then
                 ((Dr.Dir = Dir_To and then Dr.Left > Dr.Right)
                  or else (Dr.Dir = Dir_Downto and then Dr.Left < Dr.Right))
               then
                  return Stmt_Empty (Cx.B, Span);
               end if;

               --  Emit as Stmt::For with a signed 32-bit local iterator variable.
               declare
                  Saved_Locals : constant Natural := Cx.Num_Locals;
                  It_Ty : constant U32 := Make_Bits_Type (Cx.B, 32, True, False);
                  Iname : aliased constant String := Node_Name (Iter);
                  Ivar  : constant U32 := Module_Var
                    (Cx.B, Str_Addr (Iname), U32 (Iname'Length),
                     Var_Local, It_Ty, No_Idx, 0, Node_Span (Iter));
                  function To_U64 is new Ada.Unchecked_Conversion (Int64, U64);
                  Init_Val : constant U32 :=
                    (if Have_Rng then Expr_Const_U64 (Cx.B, To_U64 (Dr.Left), It_Ty, Span)
                     else Coerce_Expr
                       (Cx.B, Emit_Expr (Cx, Syn_Inst, Get_Left_Limit (Rc)), It_Ty, Span));
                  Init_S   : aliased U32_Array (0 .. 0) :=
                    (0 => Stmt_Local (Cx.B, Ivar, Init_Val, Span));
                  Ref_I1   : constant U32 := Expr_Ref (Cx.B, Ivar, It_Ty, Span);
                  Lim_E    : constant U32 :=
                    (if Have_Rng then Expr_Const_U64 (Cx.B, To_U64 (Dr.Right), It_Ty, Span)
                     else Coerce_Expr
                       (Cx.B, Emit_Expr (Cx, Syn_Inst, Get_Right_Limit (Rc)), It_Ty, Span));
                  Cond_E   : constant U32 := Expr_Binary
                    (Cx.B, (if Dr.Dir = Dir_To then Bin_Le else Bin_Ge),
                     Ref_I1, Lim_E, Make_Bool_Ty (Cx.B), Span);
                  Ref_I2   : constant U32 := Expr_Ref (Cx.B, Ivar, It_Ty, Span);
                  One_E    : constant U32 := Expr_Const_U64 (Cx.B, 1, It_Ty, Span);
                  Step_E   : aliased U32_Array (0 .. 0) :=
                    (0 => Expr_Assign
                       (Cx.B, Ref_I2, One_E, 0,
                        (if Dr.Dir = Dir_To then Bin_Add else Bin_Sub), It_Ty, Span));
                  Body_S   : U32;
               begin
                  Push_Local
                    (Cx, Iter, Ivar, It_Ty,
                     Get_Subtype_Object
                       (Root_Instance, Vhdl.Std_Package.Integer_Subtype_Definition),
                     It_Spec);
                  Body_S := Emit_Stmt_Chain
                    (Cx, Syn_Inst, Get_Sequential_Statement_Chain (S), Span);
                  Cx.Num_Locals := Saved_Locals;
                  return Stmt_For
                    (Cx.B, Init_S (0)'Address, 1, Cond_E,
                     Step_E (0)'Address, 1, Body_S, Span);
               end;
            end;

         when Iir_Kind_While_Loop_Statement =>
            declare
               C_N : constant Node := Get_Condition (S);
               C_E : constant U32 :=
                 (if C_N /= Null_Node then Emit_Expr (Cx, Syn_Inst, C_N)
                  else Expr_Const_U64 (Cx.B, 1, Make_Bool_Ty (Cx.B), Span));
               B_S : constant U32 := Emit_Stmt_Chain
                 (Cx, Syn_Inst, Get_Sequential_Statement_Chain (S), Span);
            begin
               return Stmt_While (Cx.B, C_E, B_S, Span);
            end;

         when Iir_Kind_Exit_Statement =>
            declare
               C_N : constant Node := Get_Condition (S);
               Brk : constant U32 := Stmt_Break (Cx.B, Span);
            begin
               if C_N = Null_Node then
                  return Brk;
               end if;
               return Stmt_If
                 (Cx.B, Emit_Expr (Cx, Syn_Inst, C_N), Brk, No_Idx, Check_None, Span);
            end;

         when Iir_Kind_Next_Statement =>
            declare
               C_N  : constant Node := Get_Condition (S);
               Cont : constant U32 := Stmt_Continue (Cx.B, Span);
            begin
               if C_N = Null_Node then
                  return Cont;
               end if;
               return Stmt_If
                 (Cx.B, Emit_Expr (Cx, Syn_Inst, C_N), Cont, No_Idx, Check_None, Span);
            end;

         when Iir_Kind_Return_Statement =>
            declare
               E_N : constant Node := Get_Expression (S);
            begin
               if E_N = Null_Node then
                  return Stmt_Return (Cx.B, No_Idx, Span);
               end if;
               declare
                  Ev : constant U32 :=
                    Emit_Expr (Cx, Syn_Inst, E_N, Cx.Cur_Ret_Typ, Cx.Cur_Ret_Ast);
                  Cv : constant U32 := Coerce_Expr (Cx.B, Ev, Cx.Cur_Ret_Ty, Span);
               begin
                  return Stmt_Return (Cx.B, Cv, Span);
               end;
            end;

         when Iir_Kind_Procedure_Call_Statement =>
            declare
               Call : constant Node := Get_Procedure_Call (S);
               Imp  : Node;
               Def  : Iir_Predefined_Functions;
            begin
               Imp := Get_Implementation (Call);
               Def := (if Imp /= Null_Node then Get_Implicit_Definition (Imp)
                       else Iir_Predefined_None);
               if Def /= Iir_Predefined_None then
                  --  Ignored simulation-only procedures (std.env.stop, textio.write, ...).
                  declare
                     U : constant U32 := Emit_Construct
                       (Cx.B, "statement", "report statement", Span);
                     pragma Unreferenced (U);
                  begin
                     return Stmt_Empty (Cx.B, Span);
                  end;
               end if;
               declare
                  Arg_Exprs     : aliased U32_Array (0 .. Max_Sub_Args - 1) := (others => No_Idx);
                  Arg_Typs      : Type_Acc_Arr := (others => null);
                  Arg_Has_Const : Bool_Arr := (others => False);
                  Arg_Consts    : Int64_Arr := (others => 0);
                  Formal_Tys    : U32_Array (0 .. Max_Sub_Args - 1) := (others => No_Idx);
                  Formal_Dirs   : Int_Array (0 .. Max_Sub_Args - 1) := (others => Dir_In);
                  Inters        : array (1 .. Max_Sub_Args) of Node := (others => Null_Node);
                  N_Args        : Natural := 0;
                  Inter         : Node := Get_Interface_Declaration_Chain (Imp);
                  Assoc         : Node := Get_Parameter_Association_Chain (Call);
                  Assoc_Inter   : Node := Inter;
                  Sub_Idx       : U32;
                  Ret_Ty        : U32;
               begin
                  while Inter /= Null_Node and then N_Args < Max_Sub_Args loop
                     N_Args := N_Args + 1;
                     Inters (N_Args) := Inter;
                     Inter := Get_Chain (Inter);
                  end loop;
                  while Assoc /= Null_Node loop
                     declare
                        F_Node : constant Node := Get_Association_Interface (Assoc, Assoc_Inter);
                        Idx    : Natural := 0;
                     begin
                        for K in 1 .. N_Args loop
                           if Inters (K) = F_Node then
                              Idx := K;
                              exit;
                           end if;
                        end loop;
                        if Idx > 0 and then Get_Kind (Assoc) /= Iir_Kind_Association_Element_Open then
                           declare
                              Act  : constant Node := Get_Actual (Assoc);
                              I_N  : constant Node := Inters (Idx);
                              Atp  : Type_Acc := Resolve_Expr_Type (Cx, Syn_Inst, Act);
                              C_Ok : Boolean := False;
                              C_V  : Int64 := 0;
                           begin
                              if Atp = null then
                                 Atp := Get_Ast_Type_Acc (Syn_Inst, Get_Type (I_N));
                              end if;
                              if (Get_Kind (I_N) = Iir_Kind_Interface_Constant_Declaration
                                  or else Get_Mode (I_N) = Iir_In_Mode)
                                and then Get_Kind (Get_Base_Type (Get_Type (I_N))) in
                                  Iir_Kind_Integer_Type_Definition
                                  | Iir_Kind_Enumeration_Type_Definition
                              then
                                 Eval_Static_Int (Cx, Syn_Inst, Act, C_Ok, C_V);
                                 Arg_Has_Const (Idx) := C_Ok;
                                 Arg_Consts (Idx) := C_V;
                              end if;
                              Arg_Typs (Idx) := Atp;
                              Arg_Exprs (Idx - 1) := Emit_Expr (Cx, Syn_Inst, Act, Atp, Get_Type (I_N));
                           end;
                        end if;
                     end;
                     Next_Association_Interface (Assoc, Assoc_Inter);
                  end loop;
                  for K in 1 .. N_Args loop
                     if Arg_Exprs (K - 1) = No_Idx then
                        declare
                           I_N : constant Node := Inters (K);
                           Atp : constant Type_Acc := Get_Ast_Type_Acc (Syn_Inst, Get_Type (I_N));
                           Def_E : constant Node := Get_Default_Value (I_N);
                        begin
                           Arg_Typs (K) := Atp;
                           if Def_E /= Null_Node then
                              Arg_Exprs (K - 1) :=
                                Emit_Expr (Cx, Syn_Inst, Def_E, Atp, Get_Type (I_N));
                           else
                              Arg_Exprs (K - 1) := Expr_Const_U64
                                (Cx.B, 0, Emit_Type (Cx.B, Atp, Get_Type (I_N), Span), Span);
                           end if;
                        end;
                     end if;
                  end loop;
                  if Find_Or_Emit_Sub
                    (Cx, Syn_Inst, Imp, Arg_Typs, Arg_Has_Const, Arg_Consts,
                     N_Args, null, Sub_Idx, Ret_Ty, Formal_Tys, Formal_Dirs)
                  then
                     for K in 0 .. N_Args - 1 loop
                        if Formal_Dirs (K) = Dir_In and then Formal_Tys (K) /= No_Idx then
                           Arg_Exprs (K) := Coerce_Expr (Cx.B, Arg_Exprs (K), Formal_Tys (K), Span);
                        end if;
                     end loop;
                     declare
                        Ce : constant U32 := Expr_Call
                          (Cx.B, Sub_Idx,
                           (if N_Args > 0 then Arg_Exprs (0)'Address else System.Null_Address),
                           U32 (N_Args), Ret_Ty, Span);
                     begin
                        return Stmt_Expr (Cx.B, Ce, Span);
                     end;
                  end if;
                  return Stmt_Empty (Cx.B, Span);
               end;
            end;

         --  Ignored simulation-only statements (reported as construct notes).
         when Iir_Kind_Assertion_Statement =>
            declare
               U : constant U32 :=
                 Emit_Construct (Cx.B, "statement", "assertion statement", Span);
               pragma Unreferenced (U);
            begin
               return Stmt_Empty (Cx.B, Span);
            end;

         when Iir_Kind_Report_Statement =>
            declare
               U : constant U32 :=
                 Emit_Construct (Cx.B, "statement", "report statement", Span);
               pragma Unreferenced (U);
            begin
               return Stmt_Empty (Cx.B, Span);
            end;

         when Iir_Kind_Wait_Statement =>
            declare
               U : constant U32 :=
                 Emit_Construct (Cx.B, "statement", "wait statement", Span);
            begin
               return Stmt_Unsupported (Cx.B, U, Span);
            end;

         when others =>
            declare
               Kname : constant String := To_Lower (Iir_Kind'Image (Get_Kind (S)));
               U : constant U32 := Emit_Construct (Cx.B, "statement", Kname, Span);
            begin
               return Stmt_Unsupported (Cx.B, U, Span);
            end;
      end case;
   end Emit_Stmt;

   ---------------------------------------------------------------------------
   --  Process statement emitter (clocked IEEE 1076.6 + combinational)
   ---------------------------------------------------------------------------

   procedure Emit_Process
     (Cx       : Mod_Ctx_Acc;
      Syn_Inst : Synth_Instance_Acc;
      Proc     : Node)
   is
      Span         : constant Sc_Span := Node_Span (Proc);
      Saved_Locals : constant Natural := Cx.Num_Locals;
      Proc_Id      : constant Natural := Cx.Proc_Seq;
      Decl         : Node := Get_Declaration_Chain (Proc);
      First_S      : Node := Get_Sequential_Statement_Chain (Proc);
   begin
      Cx.Proc_Seq := Cx.Proc_Seq + 1;

      --  Declare process-local variables as module-level Var_Variable (with unique prefix)
      --  so they persist across clock cycles in clocked processes and never collide.
      while Decl /= Null_Node loop
         if Get_Kind (Decl) in
              Iir_Kind_Variable_Declaration | Iir_Kind_Constant_Declaration
         then
            declare
               Vt    : constant Type_Acc := Get_Ast_Type_Acc (Syn_Inst, Get_Type (Decl));
               Vty   : constant U32 := Emit_Type (Cx.B, Vt, Get_Type (Decl), Node_Span (Decl));
               Vname : aliased constant String :=
                 "p" & Int_Image (Int64 (Proc_Id)) & "$" & Node_Name (Decl);
               Def_E : constant Node := Get_Default_Value (Decl);
               Init  : U32 := No_Idx;
               Vidx  : U32;
               Is_C  : Boolean := False;
               C_Val : Int64 := 0;
            begin
               if Get_Kind (Decl) = Iir_Kind_Constant_Declaration
                 and then Def_E /= Null_Node
               then
                  Eval_Static_Int (Cx, Syn_Inst, Def_E, Is_C, C_Val);
               end if;
               if Def_E /= Null_Node then
                  Init := Coerce_Expr
                    (Cx.B,
                     Emit_Expr (Cx, Syn_Inst, Def_E, Vt, Get_Type (Decl)),
                     Vty, Node_Span (Decl));
               end if;
               Vidx := Module_Var
                 (Cx.B, Str_Addr (Vname), U32 (Vname'Length),
                  Var_Variable, Vty, Init, 0, Node_Span (Decl));
               Push_Local (Cx, Decl, Vidx, Vty, Vt, Get_Type (Decl), Is_C, C_Val);
            end;
         end if;
         Decl := Get_Chain (Decl);
      end loop;

      --  Case 1: Non-sensitized process with single `wait until rising_edge(clk);`
      if Get_Kind (Proc) = Iir_Kind_Process_Statement then
         if First_S /= Null_Node
           and then Get_Kind (First_S) = Iir_Kind_Wait_Statement
           and then Get_Condition_Clause (First_S) /= Null_Node
           and then Get_Timeout_Clause (First_S) = Null_Node
         then
            declare
               Is_Rise  : Boolean;
               Clk_Node : Node;
               En_Node  : Node;
            begin
               if Is_Rising_Or_Falling
                 (Get_Condition_Clause (First_S), Is_Rise, Clk_Node, En_Node)
               then
                  declare
                     Edges : aliased Int_Array (0 .. 0) :=
                       (0 => (if Is_Rise then Edge_Pos else Edge_Neg));
                     Evs   : aliased U32_Array (0 .. 0) :=
                       (0 => Emit_Expr (Cx, Syn_Inst, Clk_Node));
                     Body_S : U32 :=
                       Emit_Stmt_Chain (Cx, Syn_Inst, Get_Chain (First_S), Span);
                  begin
                     if En_Node /= Null_Node then
                        Body_S := Stmt_If
                          (Cx.B, Emit_Expr (Cx, Syn_Inst, En_Node),
                           Body_S, No_Idx, Check_None, Span);
                     end if;
                     Module_Proc
                       (Cx.B, Proc_Always_Ff, Timing_Events,
                        Edges (0)'Address, Evs (0)'Address, 1, Body_S, Span);
                     Cx.Num_Locals := Saved_Locals;
                     return;
                  end;
               end if;
            end;
         end if;

         --  Any other unsensitized process with wait -> construct error.
         declare
            Body_S : constant U32 := Emit_Stmt_Chain (Cx, Syn_Inst, First_S, Span);
         begin
            Module_Proc
              (Cx.B, Proc_Always, Timing_None,
               System.Null_Address, System.Null_Address, 0, Body_S, Span);
            Cx.Num_Locals := Saved_Locals;
            return;
         end;
      end if;

      --  Case 2: Sensitized process: check for IEEE 1076.6 clocked templates.
      if First_S /= Null_Node
        and then Get_Kind (First_S) = Iir_Kind_If_Statement
        and then Get_Chain (First_S) = Null_Node
      then
         declare
            Is_Rise  : Boolean;
            Clk_Node : Node;
            En_Node  : Node;
            Else_C   : constant Node := Get_Else_Clause (First_S);
         begin
            --  Template 2a: `if rising_edge(clk) [and en] then ... end if;`
            if Else_C = Null_Node
              and then Is_Rising_Or_Falling
                (Get_Condition (First_S), Is_Rise, Clk_Node, En_Node)
            then
               declare
                  Edges  : aliased Int_Array (0 .. 0) :=
                    (0 => (if Is_Rise then Edge_Pos else Edge_Neg));
                  Evs    : aliased U32_Array (0 .. 0) :=
                    (0 => Emit_Expr (Cx, Syn_Inst, Clk_Node));
                  Body_S : U32 := Emit_Stmt_Chain
                    (Cx, Syn_Inst, Get_Sequential_Statement_Chain (First_S), Span);
               begin
                  if En_Node /= Null_Node then
                     Body_S := Stmt_If
                       (Cx.B, Emit_Expr (Cx, Syn_Inst, En_Node),
                        Body_S, No_Idx, Check_None, Span);
                  end if;
                  Module_Proc
                    (Cx.B, Proc_Always_Ff, Timing_Events,
                     Edges (0)'Address, Evs (0)'Address, 1, Body_S, Span);
                  Cx.Num_Locals := Saved_Locals;
                  return;
               end;
            end if;

            --  Template 2b: `if rst = '0' then ... elsif rising_edge(clk) [and en] then ... end if;`
            if Else_C /= Null_Node
              and then Get_Condition (Else_C) /= Null_Node
              and then Get_Else_Clause (Else_C) = Null_Node
              and then Is_Rising_Or_Falling
                (Get_Condition (Else_C), Is_Rise, Clk_Node, En_Node)
            then
               declare
                  Rst_Pos  : Boolean;
                  Rst_Node : Node;
               begin
                  if Extract_Reset_Edge (Get_Condition (First_S), Rst_Pos, Rst_Node) then
                     declare
                        Edges  : aliased Int_Array (0 .. 1) :=
                          (0 => (if Is_Rise then Edge_Pos else Edge_Neg),
                           1 => (if Rst_Pos then Edge_Pos else Edge_Neg));
                        Evs    : aliased U32_Array (0 .. 1) :=
                          (0 => Emit_Expr (Cx, Syn_Inst, Clk_Node),
                           1 => Emit_Expr (Cx, Syn_Inst, Rst_Node));
                        Rst_Cond : constant U32 :=
                          Emit_Expr (Cx, Syn_Inst, Get_Condition (First_S));
                        Rst_S  : constant U32 := Emit_Stmt_Chain
                          (Cx, Syn_Inst, Get_Sequential_Statement_Chain (First_S), Span);
                        Clk_S  : U32 := Emit_Stmt_Chain
                          (Cx, Syn_Inst, Get_Sequential_Statement_Chain (Else_C),
                           Node_Span (Else_C));
                        Body_S : U32;
                     begin
                        if En_Node /= Null_Node then
                           Clk_S := Stmt_If
                             (Cx.B, Emit_Expr (Cx, Syn_Inst, En_Node),
                              Clk_S, No_Idx, Check_None, Node_Span (Else_C));
                        end if;
                        Body_S := Stmt_If (Cx.B, Rst_Cond, Rst_S, Clk_S, Check_None, Span);
                        Module_Proc
                          (Cx.B, Proc_Always_Ff, Timing_Events,
                           Edges (0)'Address, Evs (0)'Address, 2, Body_S, Span);
                        Cx.Num_Locals := Saved_Locals;
                        return;
                     end;
                  end if;
               end;
            end if;
         end;
      end if;

      --  Case 3: Combinational (or latch) process.
      declare
         Sens_List : constant Iir_List := Get_Sensitivity_List (Proc);
         Body_S    : constant U32 := Emit_Stmt_Chain (Cx, Syn_Inst, First_S, Span);
      begin
         if Sens_List = Iir_List_All or else Sens_List = Null_Iir_List then
            Module_Proc
              (Cx.B, Proc_Always, Timing_Implicit,
               System.Null_Address, System.Null_Address, 0, Body_S, Span);
         else
            declare
               It    : List_Iterator := List_Iterate (Sens_List);
               Edges : aliased Int_Array (0 .. 1023) := (others => Edge_Any);
               Evs   : aliased U32_Array (0 .. 1023) := (others => No_Idx);
               Cnt   : Natural := 0;
            begin
               while Is_Valid (It) and then Cnt < Evs'Length loop
                  Evs (Cnt) := Emit_Expr (Cx, Syn_Inst, Get_Element (It));
                  Cnt := Cnt + 1;
                  Next (It);
               end loop;
               if Cnt = 0 then
                  Module_Proc
                    (Cx.B, Proc_Always, Timing_Implicit,
                     System.Null_Address, System.Null_Address, 0, Body_S, Span);
               else
                  Module_Proc
                    (Cx.B, Proc_Always, Timing_Events,
                     Edges (0)'Address, Evs (0)'Address, U32 (Cnt), Body_S, Span);
               end if;
            end;
         end if;
      end;

      Cx.Num_Locals := Saved_Locals;
   end Emit_Process;

   ---------------------------------------------------------------------------
   --  Concurrent declarations & statements inside an architecture / block / generate
   ---------------------------------------------------------------------------

   procedure Emit_Decls
     (Cx       : Mod_Ctx_Acc;
      Syn_Inst : Synth_Instance_Acc;
      Decls    : Node;
      Prefix   : String)
   is
      D : Node := Decls;
   begin
      while D /= Null_Node loop
         case Get_Kind (D) is
            when Iir_Kind_Signal_Declaration =>
               declare
                  Vt : constant Valtyp := Get_Value (Syn_Inst, D);
               begin
                  if Vt /= No_Valtyp and then Vt.Val /= null
                    and then Vt.Val.Kind = Value_Signal
                  then
                     declare
                        Span  : constant Sc_Span := Node_Span (D);
                        Sname : aliased constant String :=
                          (if Prefix'Length > 0 then Prefix & "$" & Node_Name (D)
                           else Node_Name (D));
                        Ty    : constant U32 :=
                          Emit_Type (Cx.B, Vt.Typ, Get_Type (D), Span);
                        Init  : U32 := No_Idx;
                        Vidx  : U32;
                     begin
                        if Vt.Val.Init /= null then
                           Init := Emit_Memtyp_Const
                             (Cx.B, Get_Memtyp ((Vt.Typ, Vt.Val.Init)),
                              Get_Type (D), Ty, Span);
                        end if;
                        Vidx := Module_Var
                          (Cx.B, Str_Addr (Sname), U32 (Sname'Length),
                           Var_Variable, Ty, Init, 0, Span);
                        Register_Sig (Cx, Vt.Val.S, Vidx, Ty, Vt.Typ, Get_Type (D));
                     end;
                  end if;
               end;

            when Iir_Kind_Variable_Declaration =>
               --  Shared variable -> construct error (not synthesizable).
               if Get_Shared_Flag (D) then
                  declare
                     U : constant U32 :=
                       Emit_Construct (Cx.B, "declaration", "shared variable", Node_Span (D));
                     pragma Unreferenced (U);
                  begin
                     null;
                  end;
               end if;

            when Iir_Kind_File_Declaration =>
               declare
                  U : constant U32 :=
                    Emit_Construct (Cx.B, "declaration", "file declaration", Node_Span (D));
                  pragma Unreferenced (U);
               begin
                  null;
               end;

            when others =>
               null;
         end case;
         D := Get_Chain (D);
      end loop;
   end Emit_Decls;

   procedure Emit_Instantiation
     (Cx       : Mod_Ctx_Acc;
      Syn_Inst : Synth_Instance_Acc;
      Stmt     : Node;
      Prefix   : String;
      Depth, Max_Depth : Natural)
   is
      Span      : constant Sc_Span := Node_Span (Stmt);
      Inst_Name : aliased constant String :=
        (if Prefix'Length > 0 then Prefix & "$" & Node_Name (Stmt)
         else Node_Name (Stmt));
      Is_Comp   : constant Boolean := Is_Component_Instantiation (Stmt);
      Sub_Inst  : Synth_Instance_Acc := Get_Sub_Instance (Syn_Inst, Stmt);
      Callee_Mod : U32 := No_Idx;
      Lib_Cell  : String (1 .. 256) := (others => ' ');
      Lib_Len   : Natural := 0;
      Port_Decl_Chain : Node := Null_Node;
      Port_Inst : Synth_Instance_Acc := null;
      Is_Blackbox : Boolean := False;
   begin
      if Is_Comp then
         declare
            Comp_Cfg : constant Node :=
              (if Sub_Inst /= null then Get_Instance_Config (Sub_Inst) else Null_Node);
            Comp_Node : constant Node :=
              Get_Named_Entity (Get_Instantiated_Unit (Stmt));
         begin
            Port_Decl_Chain := Get_Port_Chain (Comp_Node);
            Port_Inst := Sub_Inst;
            if Comp_Cfg = Null_Node
              or else Get_Binding_Indication (Comp_Cfg) = Null_Node
            then
               Is_Blackbox := True;
               declare
                  Cn : constant String := Node_Name (Comp_Node);
                  L  : constant Natural := Natural'Min (Cn'Length, Lib_Cell'Length);
               begin
                  Lib_Cell (1 .. L) := Cn (Cn'First .. Cn'First + L - 1);
                  Lib_Len := L;
               end;
            else
               declare
                  Ent_Inst : constant Synth_Instance_Acc :=
                    Get_Component_Instance (Sub_Inst);
                  Arch     : constant Node := Get_Source_Scope (Ent_Inst);
                  Ent      : constant Node := Get_Entity (Arch);
                  Sub_Cfg  : constant Node := Get_Instance_Config (Ent_Inst);
               begin
                  Callee_Mod := Emit_Module
                    (Cx.B, Ent, Arch, Sub_Cfg, Ent_Inst, Depth + 1, Max_Depth);
                  Port_Decl_Chain := Get_Port_Chain (Ent);
                  Port_Inst := Ent_Inst;
               end;
            end if;
         end;
      else
         declare
            Arch    : constant Node := Get_Source_Scope (Sub_Inst);
            Ent     : constant Node := Get_Entity (Arch);
            Sub_Cfg : constant Node := Get_Instance_Config (Sub_Inst);
         begin
            Callee_Mod := Emit_Module
              (Cx.B, Ent, Arch, Sub_Cfg, Sub_Inst, Depth + 1, Max_Depth);
            Port_Decl_Chain := Get_Port_Chain (Ent);
            Port_Inst := Sub_Inst;
         end;
      end if;

      --  Collect port connections in port declaration order.
      declare
         Max_Ports : constant := 1024;
         Conns     : aliased U32_Array (0 .. Max_Ports - 1) := (others => No_Idx);
         Part_Vars : U32_Array (0 .. Max_Ports - 1) := (others => No_Idx);
         C_Name_Ptrs : aliased Addr_Array (0 .. Max_Ports - 1) :=
           (others => System.Null_Address);
         C_Name_Lens : aliased U32_Array (0 .. Max_Ports - 1) := (others => 0);
         Port_Nodes : array (0 .. Max_Ports - 1) of Node := (others => Null_Node);
         N_Ports   : Natural := 0;
         P         : Node := Port_Decl_Chain;
      begin
         while P /= Null_Node and then N_Ports < Max_Ports loop
            Port_Nodes (N_Ports) := P;
            N_Ports := N_Ports + 1;
            P := Get_Chain (P);
         end loop;

         --  Walk port map aspect chain and match each association to its formal port.
         declare
            Assoc       : Node := Get_Port_Map_Aspect_Chain (Stmt);
            Assoc_Inter : Node :=
              (if Is_Comp then
                  Get_Port_Chain (Get_Named_Entity (Get_Instantiated_Unit (Stmt)))
               else Port_Decl_Chain);
         begin
            while Assoc /= Null_Node loop
               declare
                  Formal : constant Node :=
                    Get_Association_Interface (Assoc, Assoc_Inter);
                  F_Name : constant Name_Id := Get_Identifier (Formal);
                  P_Idx  : Integer := -1;
               begin
                  for I in 0 .. N_Ports - 1 loop
                     if Get_Identifier (Port_Nodes (I)) = F_Name then
                        P_Idx := I;
                        exit;
                     end if;
                  end loop;

                  if P_Idx >= 0
                    and then Get_Kind (Assoc) in
                      Iir_Kind_Association_Element_By_Expression
                    | Iir_Kind_Association_Element_By_Name
                  then
                     declare
                        Callee_Port : constant Node := Port_Nodes (P_Idx);
                        P_Vt : constant Valtyp :=
                          (if Port_Inst /= null then Get_Value (Port_Inst, Callee_Port)
                           else No_Valtyp);
                        P_Typ : constant Type_Acc :=
                          (if P_Vt /= No_Valtyp then P_Vt.Typ
                           else Get_Ast_Type_Acc (Syn_Inst, Get_Type (Callee_Port)));
                        P_Ast : constant Node := Get_Type (Callee_Port);
                        P_Ty  : constant U32 := Emit_Type (Cx.B, P_Typ, P_Ast, Span);
                        Act   : constant Node := Get_Actual (Assoc);
                        Mode  : constant Iir_Mode := Get_Mode (Callee_Port);
                     begin
                        if Get_Whole_Association_Flag (Assoc) then
                           if Mode = Iir_In_Mode then
                              declare
                                 Av : constant U32 :=
                                   Emit_Expr (Cx, Syn_Inst, Act, P_Typ, P_Ast);
                              begin
                                 Conns (P_Idx) := Coerce_Expr (Cx.B, Av, P_Ty, Span);
                              end;
                           else
                              --  Output/Inout port: if actual type matches directly, connect;
                              --  otherwise route through a temporary wire + continuous assign.
                              declare
                                 Av  : constant U32 :=
                                   Emit_Expr (Cx, Syn_Inst, Act, P_Typ, P_Ast);
                                 Aty : constant U32 := Expr_Type (Cx.B, Av);
                              begin
                                 if Aty = P_Ty then
                                    Conns (P_Idx) := Av;
                                 else
                                    declare
                                       Tname : aliased constant String :=
                                         "$po" & Int_Image (Int64 (Cx.Tmp_Seq));
                                       Tvar : U32;
                                    begin
                                       Cx.Tmp_Seq := Cx.Tmp_Seq + 1;
                                       Tvar := Module_Var
                                         (Cx.B, Str_Addr (Tname), U32 (Tname'Length),
                                          Var_Wire, P_Ty, No_Idx, 0, Span);
                                       Conns (P_Idx) := Expr_Ref (Cx.B, Tvar, P_Ty, Span);
                                       Module_Assign
                                         (Cx.B, Av,
                                          Coerce_Expr
                                            (Cx.B, Expr_Ref (Cx.B, Tvar, P_Ty, Span), Aty, Span),
                                          Span);
                                    end;
                                 end if;
                              end;
                           end if;
                        else
                           --  Partial/individual port association: connect via a temp wire.
                           if Part_Vars (P_Idx) = No_Idx then
                              declare
                                 Tname : aliased constant String :=
                                   "$pp" & Int_Image (Int64 (Cx.Tmp_Seq));
                                 Tvar : U32;
                              begin
                                 Cx.Tmp_Seq := Cx.Tmp_Seq + 1;
                                 Tvar := Module_Var
                                   (Cx.B, Str_Addr (Tname), U32 (Tname'Length),
                                    Var_Wire, P_Ty, No_Idx, 0, Span);
                                 Part_Vars (P_Idx) := Tvar;
                                 Conns (P_Idx) := Expr_Ref (Cx.B, Tvar, P_Ty, Span);
                              end;
                           end if;
                           --  Assign individual formal slice/field <-> actual.
                           declare
                              Formal_N : constant Node := Get_Formal (Assoc);
                              Tmp_Ref  : constant U32 :=
                                Expr_Ref (Cx.B, Part_Vars (P_Idx), P_Ty, Span);
                              Act_E    : constant U32 := Emit_Expr (Cx, Syn_Inst, Act);
                              Act_Ty   : constant U32 := Expr_Type (Cx.B, Act_E);
                              Part_Ref : U32 := Tmp_Ref;
                           begin
                              if Formal_N /= Null_Node
                                and then Get_Kind (Formal_N) = Iir_Kind_Selected_Element
                              then
                                 declare
                                    El  : constant Node := Get_Named_Entity (Formal_N);
                                    Pos : constant Natural := Natural (Get_Element_Position (El));
                                    Ft  : constant Type_Acc :=
                                      (if P_Typ /= null and then P_Typ.Kind = Type_Record
                                       then P_Typ.Rec.E (Iir_Index32 (Pos + 1)).Typ
                                       else null);
                                    Fty : constant U32 := Emit_Type (Cx.B, Ft, Get_Type (El), Span);
                                 begin
                                    Part_Ref := Expr_Field (Cx.B, Tmp_Ref, U32 (Pos), Fty, Span);
                                 end;
                              elsif Formal_N /= Null_Node
                                and then Get_Kind (Formal_N) = Iir_Kind_Indexed_Name
                              then
                                 declare
                                    Idx_N : constant Node :=
                                      Get_Nth_Element (Get_Index_List (Formal_N), 0);
                                    Idx_E : constant U32 := Emit_Expr (Cx, Syn_Inst, Idx_N);
                                    B_L   : constant I32 :=
                                      (if P_Typ /= null and then P_Typ.Kind in Type_Vector | Type_Array
                                       then I32 (P_Typ.Abound.Left) else 0);
                                    B_R   : constant I32 :=
                                      (if P_Typ /= null and then P_Typ.Kind in Type_Vector | Type_Array
                                       then I32 (P_Typ.Abound.Right) else 0);
                                    El_Ty : constant U32 :=
                                      (if P_Typ /= null and then P_Typ.Kind in Type_Vector | Type_Array
                                       then Emit_Type (Cx.B, P_Typ.Arr_El, Null_Node, Span)
                                       else Make_Logic_Ty (Cx.B));
                                 begin
                                    Part_Ref := Expr_Index
                                      (Cx.B, Tmp_Ref, Idx_E, B_L, B_R, 1, El_Ty, Span);
                                 end;
                              end if;
                              if Mode = Iir_In_Mode then
                                 Module_Assign
                                   (Cx.B, Part_Ref,
                                    Coerce_Expr (Cx.B, Act_E, Expr_Type (Cx.B, Part_Ref), Span),
                                    Span);
                              else
                                 Module_Assign
                                   (Cx.B, Act_E,
                                    Coerce_Expr (Cx.B, Part_Ref, Act_Ty, Span),
                                    Span);
                              end if;
                           end;
                        end if;
                     end;
                  end if;
               end;
               Next_Association_Interface (Assoc, Assoc_Inter);
            end loop;

            --  Supply default expressions for unconnected input ports.
            for I in 0 .. N_Ports - 1 loop
               if Conns (I) = No_Idx
                 and then Get_Mode (Port_Nodes (I)) = Iir_In_Mode
                 and then Get_Default_Value (Port_Nodes (I)) /= Null_Node
               then
                  declare
                     Cp   : constant Node := Port_Nodes (I);
                     P_Vt : constant Valtyp :=
                       (if Port_Inst /= null then Get_Value (Port_Inst, Cp)
                        else No_Valtyp);
                     P_Typ : constant Type_Acc :=
                       (if P_Vt /= No_Valtyp then P_Vt.Typ
                        else Get_Ast_Type_Acc (Syn_Inst, Get_Type (Cp)));
                     P_Ty : constant U32 := Emit_Type (Cx.B, P_Typ, Get_Type (Cp), Span);
                  begin
                     if P_Vt /= No_Valtyp and then P_Vt.Val /= null
                       and then P_Vt.Val.Kind = Value_Signal
                       and then P_Vt.Val.Init /= null
                     then
                        Conns (I) := Emit_Memtyp_Const
                          (Cx.B, Get_Memtyp ((P_Vt.Typ, P_Vt.Val.Init)),
                           Get_Type (Cp), P_Ty, Span);
                     else
                        Conns (I) := Coerce_Expr
                          (Cx.B,
                           Emit_Expr (Cx, Syn_Inst, Get_Default_Value (Cp), P_Typ, Get_Type (Cp)),
                           P_Ty, Span);
                     end if;
                  end;
               end if;
            end loop;
         end;

         if Is_Blackbox then
            --  For library cells, populate conn_names with port names.
            declare
               --  Keep a contiguous buffer for C string slices.
               Buf : aliased String (1 .. 16384);
               Pos : Natural := 1;
            begin
               for I in 0 .. N_Ports - 1 loop
                  declare
                     Pn : constant String := Node_Name (Port_Nodes (I));
                  begin
                     if Pos + Pn'Length - 1 <= Buf'Last then
                        Buf (Pos .. Pos + Pn'Length - 1) := Pn;
                        C_Name_Ptrs (I) := Buf (Pos)'Address;
                        C_Name_Lens (I) := U32 (Pn'Length);
                        Pos := Pos + Pn'Length;
                     end if;
                  end;
               end loop;
               Module_Inst
                 (Cx.B, Str_Addr (Inst_Name), U32 (Inst_Name'Length),
                  No_Idx,
                  Str_Addr (Lib_Cell (1 .. Lib_Len)), U32 (Lib_Len),
                  (if N_Ports > 0 then C_Name_Ptrs (0)'Address else System.Null_Address),
                  (if N_Ports > 0 then C_Name_Lens (0)'Address else System.Null_Address),
                  (if N_Ports > 0 then Conns (0)'Address else System.Null_Address),
                  U32 (N_Ports), Span);
            end;
         else
            Module_Inst
              (Cx.B, Str_Addr (Inst_Name), U32 (Inst_Name'Length),
               Callee_Mod,
               System.Null_Address, 0,
               System.Null_Address,
               System.Null_Address,
               (if N_Ports > 0 then Conns (0)'Address else System.Null_Address),
               U32 (N_Ports), Span);
         end if;
      end;
   end Emit_Instantiation;

   procedure Emit_Concurrent_Statements
     (Cx       : Mod_Ctx_Acc;
      Syn_Inst : Synth_Instance_Acc;
      First    : Node;
      Prefix   : String;
      Depth, Max_Depth : Natural)
   is
      S : Node := First;
   begin
      while S /= Null_Node loop
         declare
            Span : constant Sc_Span := Node_Span (S);
         begin
            case Get_Kind (S) is
               when Iir_Kind_Concurrent_Simple_Signal_Assignment =>
                  declare
                     T_Typ : Type_Acc;
                     T_Ast : Node;
                     Lhs   : constant U32 :=
                       Emit_Target (Cx, Syn_Inst, Get_Target (S), T_Typ, T_Ast);
                     Lhs_Ty : constant U32 := Expr_Type (Cx.B, Lhs);
                     Val   : constant U32 := Emit_Waveform
                       (Cx, Syn_Inst, Get_Waveform_Chain (S), T_Typ, T_Ast, Span);
                  begin
                     if Val /= No_Idx then
                        Module_Assign (Cx.B, Lhs, Coerce_Expr (Cx.B, Val, Lhs_Ty, Span), Span);
                     end if;
                  end;

               when Iir_Kind_Concurrent_Conditional_Signal_Assignment =>
                  declare
                     Body_S : constant U32 := Emit_Conditional_Waveforms_Stmt
                       (Cx, Syn_Inst, Get_Target (S),
                        Get_Conditional_Waveform_Chain (S), False, Span);
                  begin
                     Module_Proc
                       (Cx.B, Proc_Always, Timing_Implicit,
                        System.Null_Address, System.Null_Address, 0, Body_S, Span);
                  end;

               when Iir_Kind_Concurrent_Selected_Signal_Assignment =>
                  declare
                     Target : constant Node := Get_Target (S);
                     Sel_N  : constant Node := Get_Expression (S);
                     Sel_T  : constant Type_Acc := Resolve_Expr_Type (Cx, Syn_Inst, Sel_N);
                     Sel_Ast : constant Node := Get_Type (Sel_N);
                     Sel_E  : constant U32 := Emit_Expr (Cx, Syn_Inst, Sel_N, Sel_T, Sel_Ast);
                     Sel_Ty : constant U32 := Expr_Type (Cx.B, Sel_E);
                     Handle : constant U32 := Case_Begin
                       (Cx.B, (if Get_Matching_Flag (S) then Case_X else Case_Normal),
                        Check_None, Sel_E, Span);
                     Ch     : Node := Get_Selected_Waveform_Chain (S);
                     Matches : aliased U32_Array (0 .. 1023);
                     N_M     : Natural := 0;
                     Is_Def  : Boolean := False;
                     Case_S  : U32;
                  begin
                     while Ch /= Null_Node loop
                        case Get_Kind (Ch) is
                           when Iir_Kind_Choice_By_Expression =>
                              if N_M < Matches'Length then
                                 Matches (N_M) := Coerce_Expr
                                   (Cx.B,
                                    Emit_Expr (Cx, Syn_Inst, Get_Choice_Expression (Ch), Sel_T, Sel_Ast),
                                    Sel_Ty, Node_Span (Ch));
                                 N_M := N_M + 1;
                              end if;
                           when Iir_Kind_Choice_By_Others =>
                              Is_Def := True;
                           when others =>
                              null;
                        end case;

                        if not Get_Same_Alternative_Flag (Ch) then
                           declare
                              T_Typ  : Type_Acc;
                              T_Ast  : Node;
                              Lhs    : constant U32 := Emit_Target (Cx, Syn_Inst, Target, T_Typ, T_Ast);
                              Lhs_Ty : constant U32 := Expr_Type (Cx.B, Lhs);
                              Val    : constant U32 := Emit_Waveform
                                (Cx, Syn_Inst, Get_Associated_Chain (Ch), T_Typ, T_Ast, Node_Span (Ch));
                              Body_S : U32;
                           begin
                              if Val = No_Idx then
                                 Body_S := Stmt_Empty (Cx.B, Node_Span (Ch));
                              else
                                 Body_S := Stmt_Expr
                                   (Cx.B,
                                    Expr_Assign (Cx.B, Lhs, Coerce_Expr (Cx.B, Val, Lhs_Ty, Node_Span (Ch)),
                                                 0, -1, Lhs_Ty, Node_Span (Ch)),
                                    Node_Span (Ch));
                              end if;
                              if Is_Def then
                                 Case_Default (Cx.B, Handle, Body_S);
                              else
                                 Case_Item
                                   (Cx.B, Handle,
                                    (if N_M > 0 then Matches (0)'Address else System.Null_Address),
                                    U32 (N_M),
                                    System.Null_Address, System.Null_Address, 0, Body_S);
                              end if;
                           end;
                           N_M := 0;
                           Is_Def := False;
                        end if;
                        Ch := Get_Chain (Ch);
                     end loop;
                     Case_S := Case_End (Cx.B, Handle);
                     Module_Proc
                       (Cx.B, Proc_Always, Timing_Implicit,
                        System.Null_Address, System.Null_Address, 0, Case_S, Span);
                  end;

               when Iir_Kind_Sensitized_Process_Statement
                 | Iir_Kind_Process_Statement =>
                  Emit_Process (Cx, Syn_Inst, S);

               when Iir_Kind_If_Generate_Statement
                 | Iir_Kind_Case_Generate_Statement =>
                  declare
                     Sub_Inst : constant Synth_Instance_Acc :=
                       Get_Sub_Instance (Syn_Inst, S);
                  begin
                     if Sub_Inst /= null then
                        declare
                           Bod : constant Node := Get_Source_Scope (Sub_Inst);
                           Sub_Pfx : constant String :=
                             (if Prefix'Length > 0 then Prefix & "$" & Node_Name (S)
                              else Node_Name (S));
                        begin
                           Emit_Decls (Cx, Sub_Inst, Get_Declaration_Chain (Bod), Sub_Pfx);
                           Emit_Concurrent_Statements
                             (Cx, Sub_Inst, Get_Concurrent_Statement_Chain (Bod),
                              Sub_Pfx, Depth, Max_Depth);
                        end;
                     end if;
                  end;

               when Iir_Kind_For_Generate_Statement =>
                  declare
                     Iter     : constant Node := Get_Parameter_Specification (S);
                     Bod      : constant Node := Get_Generate_Statement_Body (S);
                     It_Rng   : constant Type_Acc :=
                       Get_Subtype_Object (Syn_Inst, Get_Type (Iter));
                     Gen_Inst : constant Synth_Instance_Acc :=
                       Get_Sub_Instance (Syn_Inst, S);
                     Len      : constant Uns32 := Get_Range_Length (It_Rng.Drange);
                  begin
                     for I in 1 .. Len loop
                        declare
                           Sub_Inst : constant Synth_Instance_Acc :=
                             Get_Generate_Sub_Instance (Gen_Inst, Positive (I));
                           Sub_Pfx  : constant String :=
                             (if Prefix'Length > 0 then
                                 Prefix & "$" & Node_Name (S) & "_" & Int_Image (Int64 (I - 1))
                              else Node_Name (S) & "_" & Int_Image (Int64 (I - 1)));
                        begin
                           Emit_Decls (Cx, Sub_Inst, Get_Declaration_Chain (Bod), Sub_Pfx);
                           Emit_Concurrent_Statements
                             (Cx, Sub_Inst, Get_Concurrent_Statement_Chain (Bod),
                              Sub_Pfx, Depth, Max_Depth);
                        end;
                     end loop;
                  end;

               when Iir_Kind_Block_Statement =>
                  declare
                     Blk_Inst : constant Synth_Instance_Acc :=
                       Get_Sub_Instance (Syn_Inst, S);
                     Sub_Pfx  : constant String :=
                       (if Prefix'Length > 0 then Prefix & "$" & Node_Name (S)
                        else Node_Name (S));
                  begin
                     Emit_Decls (Cx, Blk_Inst, Get_Declaration_Chain (S), Sub_Pfx);
                     Emit_Concurrent_Statements
                       (Cx, Blk_Inst, Get_Concurrent_Statement_Chain (S),
                        Sub_Pfx, Depth, Max_Depth);
                  end;

               when Iir_Kind_Component_Instantiation_Statement =>
                  Emit_Instantiation (Cx, Syn_Inst, S, Prefix, Depth, Max_Depth);

               when Iir_Kind_Concurrent_Assertion_Statement =>
                  declare
                     U : constant U32 :=
                       Emit_Construct (Cx.B, "concurrent", "concurrent assertion", Span);
                     pragma Unreferenced (U);
                  begin
                     null;
                  end;

               when Iir_Kind_Concurrent_Procedure_Call_Statement =>
                  declare
                     Call : constant Node := Get_Procedure_Call (S);
                     Imp  : Node;
                     Def  : Iir_Predefined_Functions;
                  begin
                     Imp := Get_Implementation (Call);
                     Def := (if Imp /= Null_Node then Get_Implicit_Definition (Imp)
                             else Iir_Predefined_None);
                     if Def /= Iir_Predefined_None then
                        declare
                           U : constant U32 :=
                             Emit_Construct (Cx.B, "statement", "report statement", Span);
                           pragma Unreferenced (U);
                        begin
                           null;
                        end;
                     end if;
                  end;

               when Iir_Kind_Psl_Default_Clock
                 | Iir_Kind_Psl_Declaration
                 | Iir_Kind_Psl_Assert_Directive
                 | Iir_Kind_Psl_Assume_Directive
                 | Iir_Kind_Psl_Cover_Directive
                 | Iir_Kind_Psl_Restrict_Directive =>
                  declare
                     U : constant U32 :=
                       Emit_Construct (Cx.B, "concurrent", "concurrent assertion", Span);
                     pragma Unreferenced (U);
                  begin
                     null;
                  end;

               when others =>
                  declare
                     Kname : constant String := To_Lower (Iir_Kind'Image (Get_Kind (S)));
                     U : constant U32 := Emit_Construct (Cx.B, "concurrent", Kname, Span);
                     pragma Unreferenced (U);
                  begin
                     null;
                  end;
            end case;
         end;
         S := Get_Chain (S);
      end loop;
   end Emit_Concurrent_Statements;

   ---------------------------------------------------------------------------
   --  Post-order module emitter (pre-emit children so callees precede callers)
   ---------------------------------------------------------------------------

   procedure Pre_Emit_Children
     (B        : System.Address;
      Syn_Inst : Synth_Instance_Acc;
      First    : Node;
      Depth, Max_Depth : Natural)
   is
      S : Node := First;
   begin
      while S /= Null_Node loop
         case Get_Kind (S) is
            when Iir_Kind_Component_Instantiation_Statement =>
               if Is_Component_Instantiation (S) then
                  declare
                     Comp_Inst : constant Synth_Instance_Acc :=
                       Get_Sub_Instance (Syn_Inst, S);
                     Comp_Cfg  : constant Node :=
                       (if Comp_Inst /= null then Get_Instance_Config (Comp_Inst)
                        else Null_Node);
                  begin
                     if Comp_Cfg /= Null_Node
                       and then Get_Binding_Indication (Comp_Cfg) /= Null_Node
                     then
                        declare
                           Ent_Inst : constant Synth_Instance_Acc :=
                             Get_Component_Instance (Comp_Inst);
                           Arch     : constant Node := Get_Source_Scope (Ent_Inst);
                           Ent      : constant Node := Get_Entity (Arch);
                           Sub_Cfg  : constant Node := Get_Instance_Config (Ent_Inst);
                           Dummy    : constant U32 := Emit_Module
                             (B, Ent, Arch, Sub_Cfg, Ent_Inst, Depth + 1, Max_Depth);
                           pragma Unreferenced (Dummy);
                        begin
                           null;
                        end;
                     end if;
                  end;
               else
                  declare
                     Sub_Inst : constant Synth_Instance_Acc :=
                       Get_Sub_Instance (Syn_Inst, S);
                     Arch     : constant Node := Get_Source_Scope (Sub_Inst);
                     Ent      : constant Node := Get_Entity (Arch);
                     Sub_Cfg  : constant Node := Get_Instance_Config (Sub_Inst);
                     Dummy    : constant U32 := Emit_Module
                       (B, Ent, Arch, Sub_Cfg, Sub_Inst, Depth + 1, Max_Depth);
                     pragma Unreferenced (Dummy);
                  begin
                     null;
                  end;
               end if;

            when Iir_Kind_If_Generate_Statement
              | Iir_Kind_Case_Generate_Statement =>
               declare
                  Sub_Inst : constant Synth_Instance_Acc := Get_Sub_Instance (Syn_Inst, S);
               begin
                  if Sub_Inst /= null then
                     Pre_Emit_Children
                       (B, Sub_Inst,
                        Get_Concurrent_Statement_Chain (Get_Source_Scope (Sub_Inst)),
                        Depth, Max_Depth);
                  end if;
               end;

            when Iir_Kind_For_Generate_Statement =>
               declare
                  Iter     : constant Node := Get_Parameter_Specification (S);
                  Bod      : constant Node := Get_Generate_Statement_Body (S);
                  It_Rng   : constant Type_Acc :=
                    Get_Subtype_Object (Syn_Inst, Get_Type (Iter));
                  Gen_Inst : constant Synth_Instance_Acc := Get_Sub_Instance (Syn_Inst, S);
               begin
                  for I in 1 .. Get_Range_Length (It_Rng.Drange) loop
                     Pre_Emit_Children
                       (B, Get_Generate_Sub_Instance (Gen_Inst, Positive (I)),
                        Get_Concurrent_Statement_Chain (Bod), Depth, Max_Depth);
                  end loop;
               end;

            when Iir_Kind_Block_Statement =>
               Pre_Emit_Children
                 (B, Get_Sub_Instance (Syn_Inst, S),
                  Get_Concurrent_Statement_Chain (S), Depth, Max_Depth);

            when others =>
               null;
         end case;
         S := Get_Chain (S);
      end loop;
   end Pre_Emit_Children;

   function Emit_Module
     (B : System.Address; Entity, Arch, Config : Node; Inst : Synth_Instance_Acc;
      Depth, Max_Depth : Natural) return U32
   is
   begin
      --  Check deduplication cache first.
      for I in 1 .. Num_Modules loop
         if Same_Module_Shape (Emitted_Mods (I), Entity, Arch, Config, Inst) then
            return Emitted_Mods (I).Mod_Idx;
         end if;
      end loop;

      if Depth > Max_Depth then
         Emit_Diag
           (B, Sev_Error, "HierarchyTooDeep",
            "hierarchy depth exceeded limit " & Int_Image (Int64 (Max_Depth)),
            True, Node_Span (Entity));
         return No_Idx;
      end if;

      --  Emit all child modules FIRST (strict post-order invariant of sc-slang-exchange).
      Pre_Emit_Children (B, Inst, Get_Concurrent_Statement_Chain (Arch), Depth, Max_Depth);

      --  Now emit this module.
      declare
         Cx : constant Mod_Ctx_Acc := new Mod_Ctx;
         Def_Name : aliased constant String := Node_Name (Entity);
         Ent_Span : constant Sc_Span := Node_Span (Entity);
         Gen  : Node := Get_Generic_Chain (Entity);
         Port : Node := Get_Port_Chain (Entity);
         Mod_Idx : U32;
      begin
         Cx.B := B;
         Cx.Entity := Entity;
         Cx.Arch := Arch;
         Cx.Root_Inst := Inst;

         Module_Begin (B, Str_Addr (Def_Name), U32 (Def_Name'Length), Ent_Span);

         --  Generics -> Module.params
         while Gen /= Null_Node loop
            if Get_Kind (Gen) = Iir_Kind_Interface_Constant_Declaration then
               declare
                  Gname : aliased constant String := Node_Name (Gen);
                  Vt    : constant Valtyp := Get_Value (Inst, Gen);
                  Gval  : aliased constant String :=
                    Format_Generic_Val (Vt, Get_Type (Gen));
               begin
                  Module_Param
                    (B, Str_Addr (Gname), U32 (Gname'Length),
                     Str_Addr (Gval), U32 (Gval'Length));
               end;
            end if;
            Gen := Get_Chain (Gen);
         end loop;

         --  Ports -> Module.vars + Module.ports
         while Port /= Null_Node loop
            declare
               Vt    : constant Valtyp := Get_Value (Inst, Port);
               Pspan : constant Sc_Span := Node_Span (Port);
               Pname : aliased constant String := Node_Name (Port);
               Ty    : constant U32 := Emit_Type (B, Vt.Typ, Get_Type (Port), Pspan);
               Dir   : int := Dir_In;
               Vkind : int := Var_Wire;
               Init  : U32 := No_Idx;
               Vidx  : U32;
            begin
               case Get_Mode (Port) is
                  when Iir_In_Mode    => Dir := Dir_In;    Vkind := Var_Wire;
                  when Iir_Out_Mode | Iir_Buffer_Mode =>
                     Dir := Dir_Out; Vkind := Var_Variable;
                  when Iir_Inout_Mode => Dir := Dir_Inout; Vkind := Var_Tri;
                  when others         => Dir := Dir_In;    Vkind := Var_Wire;
               end case;
               if Vt /= No_Valtyp and then Vt.Val /= null
                 and then Vt.Val.Kind = Value_Signal
                 and then Vt.Val.Init /= null
                 and then Dir /= Dir_In
               then
                  Init := Emit_Memtyp_Const
                    (B, Get_Memtyp ((Vt.Typ, Vt.Val.Init)), Get_Type (Port), Ty, Pspan);
               end if;
               Vidx := Module_Var
                 (B, Str_Addr (Pname), U32 (Pname'Length),
                  Vkind, Ty, Init, 0, Pspan);
               Module_Port (B, Str_Addr (Pname), U32 (Pname'Length), Dir, Vidx);
               if Vt /= No_Valtyp and then Vt.Val /= null
                 and then Vt.Val.Kind = Value_Signal
               then
                  Register_Sig (Cx, Vt.Val.S, Vidx, Ty, Vt.Typ, Get_Type (Port));
               end if;
            end;
            Port := Get_Chain (Port);
         end loop;

         --  Entity & architecture declarations
         Emit_Decls (Cx, Inst, Get_Declaration_Chain (Entity), "");
         Emit_Decls (Cx, Inst, Get_Declaration_Chain (Arch), "");

         --  Concurrent statements (entity passive statements + architecture statements)
         Emit_Concurrent_Statements
           (Cx, Inst, Get_Concurrent_Statement_Chain (Entity), "", Depth, Max_Depth);
         Emit_Concurrent_Statements
           (Cx, Inst, Get_Concurrent_Statement_Chain (Arch), "", Depth, Max_Depth);

         Mod_Idx := Module_End (B);

         if Num_Modules < Max_Modules then
            Num_Modules := Num_Modules + 1;
            Emitted_Mods (Num_Modules) :=
              (Entity => Entity, Arch => Arch, Config => Config,
               Syn_Inst => Inst, Mod_Idx => Mod_Idx);
         end if;
         return Mod_Idx;
      end;
   end Emit_Module;

   ---------------------------------------------------------------------------
   --  Top-level elaboration entry point
   ---------------------------------------------------------------------------

   --  Find a library containing entity Prim_Id (search Last_Work_Id first, then all).
   procedure Find_Top_Unit
     (Top_Name : String;
      Lib_Id   : out Name_Id;
      Prim_Id  : out Name_Id)
   is
      Low : constant String := To_Lower (Top_Name);
      Dot : Natural := 0;
      Lib : Iir_Library_Declaration;
   begin
      Lib_Id := Last_Work_Id;
      if Lib_Id = Null_Identifier then
         Lib_Id := Std_Names.Name_Work;
      end if;

      --  Support `lib.entity` syntax as well as bare `entity`.
      for I in Low'Range loop
         if Low (I) = '.' then
            Dot := I;
            exit;
         end if;
      end loop;

      if Dot > 0 then
         Lib_Id := Name_Table.Get_Identifier (Low (Low'First .. Dot - 1));
         Prim_Id := Name_Table.Get_Identifier (Low (Dot + 1 .. Low'Last));
         return;
      end if;

      Prim_Id := Name_Table.Get_Identifier (Low);
      --  Check Last_Work_Id first; if not found, scan all user libraries.
      Lib := Libraries.Get_Library_No_Create (Lib_Id);
      if Lib /= Null_Iir and then Libraries.Find_Primary_Unit (Lib, Prim_Id) /= Null_Iir then
         return;
      end if;
      Lib := Libraries.Get_Libraries_Chain;
      while Lib /= Null_Iir loop
         if Lib /= Libraries.Std_Library
           and then Libraries.Find_Primary_Unit (Lib, Prim_Id) /= Null_Iir
         then
            Lib_Id := Get_Identifier (Lib);
            return;
         end if;
         Lib := Get_Chain (Lib);
      end loop;
   end Find_Top_Unit;

   --  Auto-discover top entity if no explicit `--top` was passed (last entity in Last_Work_Id).
   procedure Auto_Find_Top (Lib_Id : out Name_Id; Prim_Id : out Name_Id) is
      Lib : Iir_Library_Declaration;
      F   : Iir_Design_File;
      U   : Iir_Design_Unit;
   begin
      Lib_Id := (if Last_Work_Id /= Null_Identifier then Last_Work_Id
                 else Std_Names.Name_Work);
      Prim_Id := Null_Identifier;
      Lib := Libraries.Get_Library_No_Create (Lib_Id);
      if Lib = Null_Iir then
         return;
      end if;
      F := Get_Design_File_Chain (Lib);
      while F /= Null_Iir loop
         U := Get_First_Design_Unit (F);
         while U /= Null_Iir loop
            if Get_Kind (Get_Library_Unit (U)) = Iir_Kind_Entity_Declaration then
               Prim_Id := Get_Identifier (Get_Library_Unit (U));
            end if;
            U := Get_Chain (U);
         end loop;
         F := Get_Chain (F);
      end loop;
   end Auto_Find_Top;

   function Sc_Ghdl_Elaborate
     (Builder       : System.Address;
      Tops          : System.Address;
      Top_Lens      : System.Address;
      Num_Tops      : unsigned;
      Max_Depth     : unsigned;
      Max_Gen_Steps : unsigned) return int
   is
      pragma Unreferenced (Max_Gen_Steps);
      Lib_Id  : Name_Id := Null_Identifier;
      Prim_Id : Name_Id := Null_Identifier;
      Config  : Iir := Null_Iir;
      Ent     : Iir := Null_Iir;
      Inst    : Synth_Instance_Acc := null;
   begin
      Num_Modules := 0;
      Num_Noted_Enums := 0;

      if Errorout.Nbr_Errors > 0 then
         Flush_Ghdl_Diagnostics (Builder);
         return 0;
      end if;

      if Num_Tops > 0 then
         declare
            N : constant Natural := Natural (Num_Tops);
            Ptrs : Addr_Array (0 .. N - 1);
            for Ptrs'Address use Tops;
            pragma Import (Ada, Ptrs);
            Lens : U32_Array (0 .. N - 1);
            for Lens'Address use Top_Lens;
            pragma Import (Ada, Lens);
            Top_Str : constant String := C_Str (Ptrs (0), unsigned (Lens (0)));
         begin
            Find_Top_Unit (Top_Str, Lib_Id, Prim_Id);
         end;
      else
         Auto_Find_Top (Lib_Id, Prim_Id);
      end if;

      if Prim_Id = Null_Identifier then
         Emit_Diag
           (Builder, Sev_Error, "NoTopEntity",
            "no top entity found in the VHDL sources", False, Zero_Span);
         Flush_Ghdl_Diagnostics (Builder);
         return 0;
      end if;

      Libraries.Work_Library_Name := Lib_Id;
      Libraries.Load_Work_Library (Empty => True);

      Config := Vhdl.Configuration.Configure (Lib_Id, Prim_Id, Null_Identifier);
      if Config = Null_Iir or else Errorout.Nbr_Errors > 0 then
         Flush_Ghdl_Diagnostics (Builder);
         return 0;
      end if;

      Ent := Vhdl.Utils.Get_Entity_From_Configuration (Config);
      Vhdl.Configuration.Apply_Generic_Override (Ent);
      Vhdl.Configuration.Check_Entity_Declaration_Top (Ent, False);
      if Errorout.Nbr_Errors > 0 then
         Flush_Ghdl_Diagnostics (Builder);
         return 0;
      end if;

      Inst := Elab.Vhdl_Insts.Elab_Top_Unit (Get_Library_Unit (Config));
      if Inst = null or else Errorout.Nbr_Errors > 0 then
         Flush_Ghdl_Diagnostics (Builder);
         return 0;
      end if;

      declare
         Arch    : constant Node := Get_Source_Scope (Inst);
         Top_Ent : constant Node := Get_Entity (Arch);
         Sub_Cfg : constant Node := Get_Instance_Config (Inst);
         Top_Mod : constant U32 := Emit_Module
           (Builder, Top_Ent, Arch, Sub_Cfg, Inst, 0, Natural (Max_Depth));
      begin
         if Top_Mod /= No_Idx then
            Add_Top (Builder, Top_Mod);
         end if;
      end;

      Flush_Ghdl_Diagnostics (Builder);
      return 0;
   exception
      when Errorout.Compilation_Error =>
         Flush_Ghdl_Diagnostics (Builder);
         return 0;
   end Sc_Ghdl_Elaborate;

   ---------------------------------------------------------------------------
   --  List all GHDL Iir_Kind values (sorted) for `--list-kinds`
   ---------------------------------------------------------------------------

   procedure Sc_Ghdl_List_Kinds is
      N : constant Natural := Iir_Kind'Pos (Iir_Kind'Last) + 1;
      subtype Name_Buf is String (1 .. 80);
      Names : array (1 .. N) of Name_Buf := (others => (others => ' '));
      Lens  : array (1 .. N) of Natural := (others => 0);
      Idx   : Natural := 0;
   begin
      for K in Iir_Kind'Range loop
         Idx := Idx + 1;
         declare
            S : constant String := To_Lower (Iir_Kind'Image (K));
         begin
            Names (Idx) (1 .. S'Length) := S;
            Lens (Idx) := S'Length;
         end;
      end loop;
      for I in 2 .. N loop
         declare
            Key_N : constant Name_Buf := Names (I);
            Key_L : constant Natural := Lens (I);
            J     : Natural := I - 1;
         begin
            while J >= 1 and then Names (J) (1 .. Lens (J)) > Key_N (1 .. Key_L) loop
               Names (J + 1) := Names (J);
               Lens (J + 1) := Lens (J);
               J := J - 1;
            end loop;
            Names (J + 1) := Key_N;
            Lens (J + 1) := Key_L;
         end;
      end loop;
      for I in 1 .. N loop
         Ada.Text_IO.Put_Line ("Iir_Kind" & ASCII.HT & Names (I) (1 .. Lens (I)));
      end loop;
   end Sc_Ghdl_List_Kinds;

end Sc_Ghdl_Elab;
