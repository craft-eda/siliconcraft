//! Global routing file formats: the ISPD 2018 route guides (`guides`), the ISPD 2008 global
//! routing problem and route (`ispd08`) and the ISPD 2024 routing resources, nets and solution
//! (`ispd24`). None uses the database.

pub mod codes;
pub mod guides;
pub mod ispd08;
pub mod ispd24;

pub use codes::CODES;
