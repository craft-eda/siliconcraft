--  Ada bridge between libghdl (VHDL-2008 analyzer & elaborator) and the
--  C++ canonical exchange builder (`sc-slang-exchange` version 1).
with Interfaces.C; use Interfaces.C;
with System;

package Sc_Ghdl_Elab is
   function Sc_Ghdl_Init
     (Prefix      : System.Address;
      Prefix_Len  : unsigned;
      Std_Flag    : System.Address;
      Std_Len     : unsigned;
      Relaxed     : int;
      Error_Limit : unsigned) return int;
   pragma Export (C, Sc_Ghdl_Init, "sc_ghdl_init");

   function Sc_Ghdl_Add_Source
     (Builder  : System.Address;
      Lib      : System.Address;
      Lib_Len  : unsigned;
      Path     : System.Address;
      Path_Len : unsigned;
      Text     : System.Address;
      Text_Len : unsigned) return unsigned;
   pragma Export (C, Sc_Ghdl_Add_Source, "sc_ghdl_add_source");

   procedure Sc_Ghdl_Add_Generic
     (Name     : System.Address;
      Name_Len : unsigned;
      Val      : System.Address;
      Val_Len  : unsigned);
   pragma Export (C, Sc_Ghdl_Add_Generic, "sc_ghdl_add_generic");

   function Sc_Ghdl_Elaborate
     (Builder       : System.Address;
      Tops          : System.Address;
      Top_Lens      : System.Address;
      Num_Tops      : unsigned;
      Max_Depth     : unsigned;
      Max_Gen_Steps : unsigned) return int;
   pragma Export (C, Sc_Ghdl_Elaborate, "sc_ghdl_elaborate");

   procedure Sc_Ghdl_List_Kinds;
   pragma Export (C, Sc_Ghdl_List_Kinds, "sc_ghdl_list_kinds");
end Sc_Ghdl_Elab;
