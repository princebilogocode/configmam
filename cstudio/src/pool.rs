//! Fils de calcul. Ils attendent activement quelques microsecondes entre deux étapes, puis s'endorment :
//! rapides pendant le calcul, invisibles pendant une lecture du disque.

use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::*};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

type Job = *const (dyn Fn(usize) + Sync);

struct Shared {
    /// Numéro de l'étape en cours ; change à chaque `run`.
    step: AtomicUsize,
    job: UnsafeCell<Option<SendJob>>,
    next: AtomicUsize,
    count: AtomicUsize,
    /// Fils entrés dans l'étape en cours, et `CLOSED` quand il est trop tard pour entrer.
    gate: AtomicUsize,
    sleepers: AtomicUsize,
    lock: Mutex<()>,
    wake: Condvar,
    stop: AtomicBool,
}

// SAFETY: `job` n'est écrit que porte fermée et vide, et lu seulement par un fil entré.
unsafe impl Sync for Shared {}
const CLOSED: usize = 1 << 31;

#[derive(Clone, Copy)]
struct SendJob(Job);
// SAFETY: `run` ne rend la main que lorsque tous les fils ont fini avec le pointeur.
unsafe impl Send for SendJob {}

pub struct Pool {
    s: Arc<Shared>,
    threads: Vec<JoinHandle<()>>,
}

const SPIN: usize = 4000;

impl Pool {
    pub fn new(threads: usize) -> Pool {
        let s = Arc::new(Shared {
            step: AtomicUsize::new(0),
            job: UnsafeCell::new(None),
            next: AtomicUsize::new(0),
            count: AtomicUsize::new(0),
            gate: AtomicUsize::new(CLOSED),
            sleepers: AtomicUsize::new(0),
            lock: Mutex::new(()),
            wake: Condvar::new(),
            stop: AtomicBool::new(false),
        });
        let threads = (1..threads.max(1))
            .map(|_| {
                let s = s.clone();
                std::thread::spawn(move || {
                    crate::os::background_priority();
                    worker(&s)
                })
            })
            .collect();
        Pool { s, threads }
    }

    pub fn threads(&self) -> usize {
        self.threads.len() + 1
    }

    /// Exécute `f(0)..f(n)` sur tous les fils et attend la fin.
    pub fn run(&self, n: usize, f: impl Fn(usize) + Sync) {
        if n <= 1 || self.threads.is_empty() {
            (0..n).for_each(f);
            return;
        }
        let s = &*self.s;
        let r: &(dyn Fn(usize) + Sync) = &f;
        // SAFETY: la durée de vie est effacée, mais `run` attend que tous les fils entrés soient sortis avant de
        // rendre `f`, et la porte est fermée ici : personne ne lit `job`.
        unsafe { *s.job.get() = Some(SendJob(std::mem::transmute::<&(dyn Fn(usize) + Sync), Job>(r))) };
        s.next.store(0, Relaxed);
        s.count.store(n, Relaxed);
        s.gate.store(0, SeqCst);
        s.step.fetch_add(1, SeqCst);
        if s.sleepers.load(SeqCst) > 0 {
            let _g = s.lock.lock().unwrap();
            s.wake.notify_all();
        }
        loop {
            let i = s.next.fetch_add(1, Relaxed);
            if i >= n {
                break;
            }
            f(i);
        }
        // Plus rien à distribuer : un fil encore endormi n'a plus à venir, on ne l'attend pas.
        s.gate.fetch_or(CLOSED, AcqRel);
        let mut spins = 0;
        while s.gate.load(Acquire) != CLOSED {
            spins += 1;
            if spins < SPIN { std::hint::spin_loop() } else { std::thread::yield_now() }
        }
    }
}

fn worker(s: &Shared) {
    let mut seen = 0;
    loop {
        let mut spins = 0;
        while s.step.load(Acquire) == seen {
            spins += 1;
            if spins < SPIN {
                std::hint::spin_loop();
                continue;
            }
            let mut g = s.lock.lock().unwrap();
            s.sleepers.fetch_add(1, SeqCst);
            while s.step.load(SeqCst) == seen {
                g = s.wake.wait(g).unwrap();
            }
            s.sleepers.fetch_sub(1, SeqCst);
        }
        seen = s.step.load(Acquire);
        if s.stop.load(Acquire) {
            return;
        }
        if s.gate.try_update(AcqRel, Acquire, |g| (g & CLOSED == 0).then_some(g + 1)).is_err() {
            continue;
        }
        // SAFETY: entré dans l'étape : `job` est écrit, et ne change plus avant notre sortie.
        let job = unsafe { (*s.job.get()).unwrap() };
        let n = s.count.load(Relaxed);
        loop {
            let i = s.next.fetch_add(1, Relaxed);
            if i >= n {
                break;
            }
            // SAFETY: voir `run`.
            unsafe { (*job.0)(i) };
        }
        s.gate.fetch_sub(1, Release);
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        self.s.stop.store(true, SeqCst);
        self.s.step.fetch_add(1, SeqCst);
        {
            let _g = self.s.lock.lock().unwrap();
            self.s.wake.notify_all();
        }
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

/// Pointeur partagé entre fils qui écrivent chacun leur zone.
#[derive(Clone, Copy)]
pub struct Out<T>(pub *mut T);
unsafe impl<T> Send for Out<T> {}
unsafe impl<T> Sync for Out<T> {}
impl<T> Out<T> {
    /// # Safety
    /// `i` reste dans le tampon.
    pub unsafe fn at(&self, i: usize) -> *mut T {
        unsafe { self.0.add(i) }
    }
    /// # Safety
    /// Les zones demandées par des fils différents ne se recouvrent pas et restent dans le tampon.
    #[allow(clippy::mut_from_ref)]
    pub unsafe fn slice(&self, at: usize, n: usize) -> &mut [T] {
        unsafe { std::slice::from_raw_parts_mut(self.0.add(at), n) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_task_runs_once() {
        let p = Pool::new(4);
        for round in 0..2000 {
            let n = round % 37;
            let hits: Vec<AtomicUsize> = (0..n).map(|_| AtomicUsize::new(0)).collect();
            p.run(n, |i| {
                hits[i].fetch_add(1, Relaxed);
            });
            assert!(hits.iter().all(|h| h.load(Relaxed) == 1));
            if round % 500 == 0 {
                std::thread::sleep(std::time::Duration::from_millis(5)); // laisse les fils s'endormir
            }
        }
        // Étapes minuscules à la chaîne : des fils arrivent toujours en retard, sur une étape déjà fermée.
        let sum = AtomicUsize::new(0);
        for _ in 0..200_000 {
            p.run(2, |i| {
                sum.fetch_add(i + 1, Relaxed);
            });
        }
        assert_eq!(sum.into_inner(), 600_000);
    }
}
