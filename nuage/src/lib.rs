//! Modèles en ligne de CStudio.
//!
//! Tout ce qui part vers un fournisseur passe par `gate` (textes) ou `make` (créations), et nulle part ailleurs :
//! les données personnelles y sont cachées, et rien ne part quand l'option est fermée.

pub mod catalog;
pub mod config;
pub mod gate;
pub mod journal;
pub mod make;
pub mod mask;
pub mod net;
pub mod own;
pub mod picture;
pub mod secret;
pub mod talk;

pub use config::{Account, Config, Store};
