//! Plusieurs modèles à la fois : qui occupe quelle place, qui attend, et qui calcule.

use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::Duration;

#[derive(Default, Clone)]
struct Place {
    model: String,
    busy: bool,
    /// Rang de la dernière demande, 0 : jamais.
    used: u64,
}

#[derive(Default)]
struct Book {
    places: Vec<Place>,
    /// Demandes en attente, dans l'ordre : numéro et modèle voulu.
    queue: Vec<(u64, String)>,
    count: u64,
}
impl Book {
    /// La place que prendrait maintenant la demande `ticket`. Celles d'avant se servent d'abord.
    fn seat(&self, ticket: u64) -> Option<usize> {
        let mut free: Vec<bool> = self.places.iter().map(|p| !p.busy).collect();
        for (t, model) in &self.queue {
            let n = match self.places.iter().position(|p| p.model == *model) {
                // Déjà en mémoire : c'est là qu'il faut aller, même s'il faut attendre.
                Some(n) => Some(n).filter(|n| std::mem::take(&mut free[*n])),
                None => {
                    let n = (0..free.len()).filter(|n| free[*n]).min_by_key(|n| (!self.places[*n].model.is_empty(), self.places[*n].used));
                    n.inspect(|n| free[*n] = false)
                }
            };
            if *t == ticket {
                return n;
            }
        }
        None
    }
}

pub struct Places {
    book: Mutex<Book>,
    wake: Condvar,
}
impl Places {
    pub fn new(n: usize) -> Places {
        Places { book: Mutex::new(Book { places: vec![Place::default(); n.max(1)], ..Default::default() }), wake: Condvar::new() }
    }
    fn book(&self) -> MutexGuard<'_, Book> {
        self.book.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// Attend une place pour ce modèle. `None` si `gone` devient vrai avant.
    pub fn enter(&self, model: &str, gone: &dyn Fn() -> bool) -> Option<usize> {
        let mut b = self.book();
        b.count += 1;
        let me = b.count;
        b.queue.push((me, model.to_owned()));
        loop {
            let left = gone();
            let n = if left { None } else { b.seat(me) };
            if left || n.is_some() {
                b.queue.retain(|q| q.0 != me);
                if let Some(n) = n {
                    b.count += 1;
                    b.places[n] = Place { model: model.to_owned(), busy: true, used: b.count };
                }
                drop(b);
                self.wake.notify_all();
                return n;
            }
            // Le délai sert à remarquer un client parti.
            b = self.wake.wait_timeout(b, Duration::from_millis(50)).unwrap_or_else(|e| e.into_inner()).0;
        }
    }
    pub fn leave(&self, n: usize) {
        self.book().places[n].busy = false;
        self.wake.notify_all();
    }
    /// Le modèle de cette place n'y est plus.
    pub fn forget(&self, n: usize) {
        self.book().places[n].model.clear();
        self.wake.notify_all();
    }
    /// Vide une place si personne ne s'en sert. Personne ne peut la prendre pendant `f`.
    pub fn evict(&self, n: usize, f: impl FnOnce()) -> bool {
        let mut b = self.book();
        if b.places[n].busy {
            return false;
        }
        f();
        b.places[n].model.clear();
        true
    }
    /// Demandes qui attendent encore une place.
    pub fn waiting(&self) -> usize {
        self.book().queue.len()
    }
    /// Aucune autre place ne travaille.
    pub fn alone(&self, n: usize) -> bool {
        self.book().places.iter().enumerate().all(|(i, p)| i == n || !p.busy)
    }
    /// La place à montrer : la dernière sollicitée, de préférence une qui travaille.
    pub fn current(&self) -> usize {
        let b = self.book();
        (0..b.places.len()).max_by_key(|n| (b.places[*n].busy, b.places[*n].used)).unwrap_or(0)
    }
    pub fn latest(&self) -> Option<String> {
        self.book().places.iter().filter(|p| !p.model.is_empty()).max_by_key(|p| p.used).map(|p| p.model.clone())
    }
}

/// Un seul calcul à la fois, chacun son tour et dans l'ordre d'arrivée. Nos fils de calcul attendent en tournant : deux
/// groupes en même temps se voleraient les cœurs.
#[derive(Default)]
pub struct Baton {
    /// Prochain numéro à donner, numéro qui calcule.
    at: Mutex<(u64, u64)>,
    wake: Condvar,
}
pub struct Turn<'a>(&'a Baton);
impl Baton {
    pub fn take(&self) -> Turn<'_> {
        self.wait(false);
        Turn(self)
    }
    /// `give` : rend d'abord la main. D'un seul geste, sinon l'autre pourrait la reprendre sans nous voir dans la file.
    fn wait(&self, give: bool) {
        let mut g = self.at.lock().unwrap_or_else(|e| e.into_inner());
        if give {
            g.1 += 1;
            self.wake.notify_all();
        }
        let me = g.0;
        g.0 += 1;
        while g.1 != me {
            g = self.wake.wait(g).unwrap_or_else(|e| e.into_inner());
        }
    }
    fn give(&self) {
        self.at.lock().unwrap_or_else(|e| e.into_inner()).1 += 1;
        self.wake.notify_all();
    }
}
impl Turn<'_> {
    /// Laisse calculer celui qui attend, s'il y en a un.
    pub fn pass(&self) {
        let g = self.0.at.lock().unwrap_or_else(|e| e.into_inner());
        let wanted = g.0 > g.1 + 1;
        drop(g);
        if wanted {
            self.0.wait(true);
        }
    }
}
impl Drop for Turn<'_> {
    fn drop(&mut self) {
        self.0.give();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

    fn until(f: impl Fn() -> bool) {
        let t = std::time::Instant::now();
        while !f() {
            assert!(t.elapsed() < Duration::from_secs(5));
            std::thread::yield_now();
        }
    }

    #[test]
    fn requests_wait_their_turn() {
        let p = Arc::new(Places::new(1));
        assert_eq!(p.enter("a", &|| false), Some(0));
        let (order, quit) = (Arc::new(Mutex::new(vec![])), Arc::new(AtomicBool::new(false)));
        let jobs: Vec<_> = (1..=3)
            .map(|i| {
                let (p2, order, quit) = (p.clone(), order.clone(), quit.clone());
                let j = std::thread::spawn(move || {
                    if let Some(n) = p2.enter("b", &|| i == 2 && quit.load(Relaxed)) {
                        order.lock().unwrap().push(i);
                        p2.leave(n);
                    }
                });
                until(|| p.waiting() == i);
                j
            })
            .collect();
        // Le deuxième abandonne pendant l'attente : il sort de la file et n'obtient jamais le modèle.
        quit.store(true, Relaxed);
        until(|| p.waiting() == 2);
        p.leave(0);
        jobs.into_iter().for_each(|j| j.join().unwrap());
        assert_eq!(*order.lock().unwrap(), [1, 3]);
        assert_eq!(p.waiting(), 0);
    }

    #[test]
    fn models_share_the_places() {
        let p = Places::new(2);
        let no = || false;
        let (a, b) = (p.enter("a", &no).unwrap(), p.enter("b", &no).unwrap());
        assert!(a != b && !p.alone(a));
        p.leave(a);
        p.leave(b);
        // Un modèle présent retrouve sa place, un nouveau prend celle du plus ancien.
        assert_eq!(p.enter("a", &no), Some(a));
        p.leave(a);
        assert_eq!(p.enter("c", &no), Some(b));
        assert_eq!((p.latest().as_deref(), p.current()), (Some("c"), b));
        // « c » travaille : une deuxième demande pour lui attend, même si l'autre place est libre.
        let calls = std::cell::Cell::new(0);
        assert_eq!(p.enter("c", &|| calls.replace(calls.get() + 1) > 2), None);
        assert!(!p.evict(b, || unreachable!()) && p.evict(a, || ()));
    }

    #[test]
    fn computing_alternates() {
        let (b, log) = (Arc::new(Baton::default()), Arc::new(Mutex::new(String::new())));
        let first = b.take();
        let jobs: Vec<_> = ['x', 'y']
            .into_iter()
            .map(|c| {
                let (b2, log) = (b.clone(), log.clone());
                let before = b.at.lock().unwrap().0;
                let j = std::thread::spawn(move || {
                    let t = b2.take();
                    for _ in 0..3 {
                        log.lock().unwrap().push(c);
                        t.pass();
                    }
                });
                until(|| b.at.lock().unwrap().0 > before);
                j
            })
            .collect();
        drop(first);
        jobs.into_iter().for_each(|j| j.join().unwrap());
        assert_eq!(*log.lock().unwrap(), "xyxyxy");
    }
}
