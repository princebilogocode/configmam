//! macOS, iOS et Android : la mémoire est unifiée, il n'y a pas de cache graphique dédié à piloter.
//!
//! L'API reste la même que sous Windows pour que le moteur ne change pas de chemin : `start` rend `None`,
//! et les experts vivent alors en RAM et sur le SSD. Le reste est inatteignable mais garde les mêmes signatures.

use crate::os::Region;
use std::collections::HashMap;
use std::sync::mpsc::Sender;

/// Place d'une couche dans un cache graphique. Sans carte, aucune instance n'est créée.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place;

/// Ce qu'une carte rend au moteur.
pub struct Fetched {
    pub id: usize,
    /// None : la carte a échoué, il faut relire le SSD.
    pub data: Option<Region>,
}

/// Côté cache : sans carte dédiée, il n'y a rien à suivre.
pub struct Vram {
    /// Place de chaque couche d'expert sur la carte.
    pub places: HashMap<usize, Place>,
    pub used: u64,
    pub budget: u64,
    pub fetched: u64,
}

impl Vram {
    /// Aucune carte dédiée accessible depuis Direct3D 12 sur macOS : le moteur reste en RAM + SSD.
    pub fn start(_sizes: &[u32], _tx: Sender<Fetched>) -> Option<Vram> {
        None
    }

    pub fn name(&self) -> &str {
        "mémoire unifiée"
    }

    /// Sans carte, la place disponible ne varie pas.
    pub fn adapt(&mut self) {
        self.places.clear();
        self.used = 0;
        self.budget = 0;
    }

    /// Sans carte, la couche reste en RAM et est simplement relâchée.
    pub fn store(&mut self, _slot: usize, _data: Region, _mine: f32, _worth: impl Fn(usize) -> f32) {}

    /// Sans carte, aucune copie n'existe : le tampon est rendu à l'appelant.
    pub fn fetch(&mut self, _slot: usize, data: Region) -> Result<(), Region> {
        Err(data)
    }

    pub fn abandon(&mut self) {
        self.places.clear();
        self.used = 0;
        self.budget = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_card_means_no_cache() {
        let (tx, _rx) = std::sync::mpsc::channel();
        assert!(Vram::start(&[1 << 20], tx).is_none());
        let mut v = Vram { places: HashMap::new(), used: 0, budget: 0, fetched: 0 };
        let r = Region::new(4096).unwrap();
        assert!(v.fetch(0, r).is_err());
        v.store(0, Region::new(4096).unwrap(), 1.0, |_| 0.0);
        assert!(v.places.is_empty() && v.used == 0);
    }
}
