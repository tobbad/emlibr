//! Pool von Puffern, Rust-Pendant zu `buffer_pool.h` / `buffer_pool.c`.
//!
//! Ein [`BufferPool<N, CNT>`] besitzt `CNT` Puffer zu je `N` Bytes. Mit
//! [`alloc`](BufferPool::alloc) wird ein freier Puffer vergeben; der Pool
//! liefert dessen Index, über den der Puffer angesprochen wird
//! (`pool[idx]` bzw. [`get_mut`](BufferPool::get_mut)).
//!
//! Wie in emLibC gilt ein Puffer als frei, sobald er [`BufferState::Ready`]
//! ist, also wenn seine Daten vollständig gelesen ([`Buffer::get`],
//! [`Buffer::consume`]), mit [`Buffer::clear`] verworfen oder mit
//! [`release`](BufferPool::release) zurückgegeben wurden.
//!
//! Vergabestrategie ([`BufferType`] des Pools):
//!
//! * [`BufferType::Linear`]: der erste freie Puffer.
//! * [`BufferType::Ring`]: strikt reihum. Ist der nächste noch belegt, ist
//!   der Pool voll; so bleibt die Vergabe- gleich der Verbrauchsreihenfolge
//!   (siehe [`next_used`](BufferPool::next_used)), z.B. für eine TX-Queue.
//!
//! ## Unterschiede zu emLibC
//!
//! * Kein Heap: `N` und `CNT` sind Const Generics, der Pool kann in einer
//!   `static` liegen.
//! * Puffer werden über ihren Index statt über Zeiger angesprochen; ein
//!   fremder Puffer kann damit gar nicht zurückgegeben werden.
//! * `buffer_pool_return` (prüft nur) und das Freigeben in
//!   `serial_release_tx` sind in [`release`](BufferPool::release) vereint.
//! * [`write_to`](BufferPool::write_to) gibt alle Puffer aus (C: nur den ersten).

use core::fmt;
use core::ops::{Index, IndexMut};

use crate::buffer::{Buffer, BufferState, BufferType};
use crate::common::{EmError, EmResult, NL};

/// Pool aus `CNT` Puffern zu je `N` Bytes (`buffer_pool_t`).
#[derive(Debug, Clone)]
pub struct BufferPool<const N: usize, const CNT: usize> {
    buffers: [Buffer<N>; CNT],
    kind: BufferType,
    next: usize,
}

impl<const N: usize, const CNT: usize> BufferPool<N, CNT> {
    /// Neuer Pool (`buffer_pool_new`). `const`, damit er in einer `static` liegen kann.
    ///
    /// * `line_type`: Speicherorganisation jedes einzelnen Puffers.
    /// * `kind`: Vergabestrategie des Pools.
    pub const fn new(line_type: BufferType, kind: BufferType) -> Self {
        assert!(
            CNT > 0 && CNT <= u8::MAX as usize,
            "BufferPool: 0 < CNT <= 255"
        );
        let mut buffers = [const { Buffer::<N>::new(BufferType::Linear) }; CNT];
        let mut i = 0;
        while i < CNT {
            buffers[i] = Buffer::new(line_type);
            buffers[i].set_id(i as u8);
            i += 1;
        }
        Self {
            buffers,
            kind,
            next: 0,
        }
    }

    /// Anzahl Puffer.
    pub const fn len(&self) -> usize {
        CNT
    }

    /// `false` (ein Pool hat immer mindestens einen Puffer).
    pub const fn is_empty(&self) -> bool {
        false
    }

    /// Vergabestrategie.
    pub const fn kind(&self) -> BufferType {
        self.kind
    }

    /// Anzahl freier Puffer.
    pub fn free_count(&self) -> usize {
        self.buffers.iter().filter(|b| !b.is_used()).count()
    }

    /// `true`, wenn Puffer `idx` frei ist.
    pub fn is_free(&self, idx: usize) -> bool {
        self.buffers.get(idx).is_some_and(|b| !b.is_used())
    }

    /// Vergibt einen freien Puffer und liefert dessen Index (`buffer_pool_get`).
    ///
    /// Der Puffer wird geleert, genullt und als [`BufferState::Used`]
    /// markiert. `None`, wenn kein Puffer frei ist.
    pub fn alloc(&mut self) -> Option<usize> {
        let idx = match self.kind {
            BufferType::Ring => {
                let idx = self.next;
                if self.buffers[idx].is_used() {
                    return None;
                }
                self.next = (idx + 1) % CNT;
                idx
            }
            BufferType::Linear => self.buffers.iter().position(|b| !b.is_used())?,
        };
        let b = &mut self.buffers[idx];
        b.reset();
        b.claim();
        Some(idx)
    }

    /// Gibt Puffer `idx` zurück, egal ob er noch Daten enthält
    /// (`serial_release_tx` + `buffer_pool_return`).
    pub fn release(&mut self, idx: usize) -> EmResult {
        self.buffers
            .get_mut(idx)
            .ok_or(EmError::OutOfRange)?
            .clear();
        Ok(())
    }

    /// Erster belegter Puffer, der im Ring nach `after` kommt (`after`
    /// selbst ausgenommen) (`buffer_pool_next_used`). Bei einem Ring-Pool ist
    /// das der älteste noch nicht verbrauchte Puffer.
    pub fn next_used(&self, after: usize) -> Option<usize> {
        if after >= CNT {
            return None;
        }
        (1..CNT)
            .map(|i| (after + i) % CNT)
            .find(|&i| self.buffers[i].is_used())
    }

    /// Zugriff auf Puffer `idx`.
    pub fn get(&self, idx: usize) -> Option<&Buffer<N>> {
        self.buffers.get(idx)
    }

    /// Veränderbarer Zugriff auf Puffer `idx`.
    pub fn get_mut(&mut self, idx: usize) -> Option<&mut Buffer<N>> {
        self.buffers.get_mut(idx)
    }

    /// Alle Puffer.
    pub fn iter(&self) -> core::slice::Iter<'_, Buffer<N>> {
        self.buffers.iter()
    }

    /// Ausgabe aller Puffer (`buffer_pool_print`).
    pub fn write_to<W: fmt::Write>(&self, w: &mut W, title: Option<&str>) -> fmt::Result {
        if let Some(t) = title {
            write!(w, "{t}{NL}")?;
        }
        write!(
            w,
            "Buffer pool with {CNT} buffers of {N} bytes, type {}{NL}",
            self.kind.as_str()
        )?;
        for b in &self.buffers {
            let state = match b.state() {
                BufferState::Ready => "free",
                BufferState::Used => "used",
            };
            write!(w, "  [{}] {state}, {} bytes{NL}", b.id(), b.used())?;
        }
        Ok(())
    }
}

impl<const N: usize, const CNT: usize> Index<usize> for BufferPool<N, CNT> {
    type Output = Buffer<N>;
    fn index(&self, idx: usize) -> &Buffer<N> {
        &self.buffers[idx]
    }
}

impl<const N: usize, const CNT: usize> IndexMut<usize> for BufferPool<N, CNT> {
    fn index_mut(&mut self, idx: usize) -> &mut Buffer<N> {
        &mut self.buffers[idx]
    }
}

// ---------------------------------------------------------------------------
// Tests (Portierung von buffer_test.cpp, Teil buffer_pool)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::string::String;

    type Pool<const CNT: usize> = BufferPool<18, CNT>;

    #[test]
    fn create_pool() {
        let mut p = Pool::<8>::new(BufferType::Linear, BufferType::Linear);
        assert_eq!(p.len(), 8);
        assert_eq!(p.free_count(), 8);
        for (i, b) in p.iter().enumerate() {
            assert_eq!(b.id() as usize, i);
            assert_eq!(b.size(), 18);
        }
        let idx = p.alloc().unwrap();
        p[idx].set(b"hello").unwrap();
        let mut out = [0u8; 5];
        p[idx].get(&mut out); // leer gelesen → wieder frei
        assert!(p.is_free(idx));
    }

    #[test]
    fn release_frees_used_buffer() {
        let mut p = Pool::<2>::new(BufferType::Linear, BufferType::Linear);
        let a = p.alloc().unwrap();
        p[a].set(b"data").unwrap();
        assert!(!p.is_free(a));
        assert_eq!(p.release(a), Ok(()));
        assert!(p.is_free(a));
        assert_eq!(p.release(2), Err(EmError::OutOfRange));
    }

    #[test]
    fn ring_hands_out_in_order() {
        let mut p = Pool::<3>::new(BufferType::Linear, BufferType::Ring);
        let b: [usize; 3] = core::array::from_fn(|_| p.alloc().unwrap());
        assert_eq!(b, [0, 1, 2]);
        assert_eq!(p.alloc(), None); // voll
        p.release(b[0]).unwrap();
        p.release(b[1]).unwrap();
        assert_eq!(p.alloc(), Some(b[0]));
        assert_eq!(p.alloc(), Some(b[1]));
        assert_eq!(p.alloc(), None);
    }

    #[test]
    fn ring_does_not_skip() {
        let mut p = Pool::<3>::new(BufferType::Linear, BufferType::Ring);
        let (a, b, _c) = (p.alloc().unwrap(), p.alloc().unwrap(), p.alloc().unwrap());
        p.release(b).unwrap(); // b frei, aber a (der nächste) noch belegt
        assert_eq!(p.alloc(), None);
        p.release(a).unwrap();
        assert_eq!(p.alloc(), Some(a));
        assert_eq!(p.alloc(), Some(b));
    }

    #[test]
    fn next_used_follows_allocation_order() {
        let mut p = Pool::<3>::new(BufferType::Linear, BufferType::Ring);
        assert_eq!(p.next_used(5), None);
        let a = p.alloc().unwrap();
        assert_eq!(p.next_used(a), None); // nur a belegt
        let b = p.alloc().unwrap();
        assert_eq!(p.next_used(a), Some(b));
        let c = p.alloc().unwrap();
        p.release(a).unwrap();
        let d = p.alloc().unwrap();
        assert_eq!(d, a);
        assert_eq!(p.next_used(b), Some(c));
        assert_eq!(p.next_used(c), Some(d));
        p.release(b).unwrap();
        p.release(c).unwrap();
        assert_eq!(p.next_used(c), Some(d));
        assert_eq!(p.next_used(d), None);
    }

    #[test]
    fn linear_hands_out_first_free() {
        let mut p = Pool::<3>::new(BufferType::Linear, BufferType::Linear);
        let (a, b) = (p.alloc().unwrap(), p.alloc().unwrap());
        p.release(a).unwrap();
        assert_eq!(p.alloc(), Some(a));
        assert_eq!(p.alloc(), Some(2));
        assert_ne!(b, 2);
        assert_eq!(p.alloc(), None);
    }

    #[test]
    fn alloc_resets_buffer() {
        let mut p = Pool::<1>::new(BufferType::Ring, BufferType::Ring);
        let a = p.alloc().unwrap();
        p[a].set(b"xyz").unwrap();
        p.release(a).unwrap();
        let a = p.alloc().unwrap();
        assert_eq!((p[a].used(), p[a].first()), (0, 0));
        assert!(p[a].raw().iter().all(|&c| c == 0));
        assert!(p[a].is_used());
    }

    #[test]
    fn print_lists_all_buffers() {
        let mut p = Pool::<2>::new(BufferType::Linear, BufferType::Ring);
        let a = p.alloc().unwrap();
        p[a].set(b"abc").unwrap();
        let mut s = String::new();
        p.write_to(&mut s, Some("Pool")).unwrap();
        assert_eq!(
            s,
            "Pool\r\nBuffer pool with 2 buffers of 18 bytes, type RING\r\n  [0] used, 3 bytes\r\n  [1] free, 0 bytes\r\n"
        );
    }
}
