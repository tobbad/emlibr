//! Linear- und Ringpuffer fester Grösse, Rust-Pendant zu `buffer.h` / `buffer.c`.
//!
//! Ein [`Buffer<N>`] hält bis zu `N` Bytes im eigenen Array (kein Heap).
//! Er arbeitet als FIFO: [`set`](Buffer::set) hängt hinten an,
//! [`get`](Buffer::get) liest vorne. Der [`BufferType`] bestimmt die
//! Speicherorganisation:
//!
//! * [`BufferType::Linear`]: Daten liegen immer zusammenhängend ab Index 0.
//! * [`BufferType::Ring`]: Daten beginnen bei `first` und können über das
//!   Ende des Arrays hinaus an den Anfang umbrechen.
//!
//! ## Unterschiede zu emLibC
//!
//! * Kein `buffer_new`/`buffer_free`: die Grösse ist ein Const Generic,
//!   der Puffer liegt auf dem Stack, in einer `static` oder einem Pool.
//! * Ein teilweises [`get`](Buffer::get) aus einem linearen Puffer
//!   verschiebt den Rest an den Anfang (C las beim nächsten Mal wieder ab 0).
//! * [`clear`](Buffer::clear) setzt bei linearen Puffern `first` auf 0.
//! * [`transfer_to`](Buffer::transfer_to) hängt immer an das Ziel an
//!   (C: lineares Ziel wurde teils überschrieben, teils ergänzt).
//! * `buffer_get_till_end` wird zu [`contiguous`](Buffer::contiguous) +
//!   [`consume`](Buffer::consume) (Zero-Copy ohne statische Hilfsstruktur).
//! * [`strip`](Buffer::strip) und [`to_lower`](Buffer::to_lower) arbeiten
//!   auf den gültigen Daten, auch wenn sie im Ring umbrechen.

use core::fmt;

use crate::common::{EmError, EmResult, NL, print_buffer};

/// Speicherorganisation eines Puffers (`b_type_e`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BufferType {
    /// Daten zusammenhängend ab Index 0 (`LINEAR`).
    #[default]
    Linear,
    /// Ringpuffer (`RING`).
    Ring,
}

impl BufferType {
    /// Name wie in emLibC (`type2Str`).
    pub const fn as_str(self) -> &'static str {
        match self {
            BufferType::Linear => "LINEAR",
            BufferType::Ring => "RING",
        }
    }
}

/// Belegungszustand eines Puffers (`state_e`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BufferState {
    /// Leer bzw. frei (`BUFFER_READY`).
    #[default]
    Ready,
    /// Enthält Daten bzw. ist vergeben (`BUFFER_USED`).
    Used,
}

impl BufferState {
    /// Name wie in emLibC (`state2Str`).
    pub const fn as_str(self) -> &'static str {
        match self {
            BufferState::Ready => "BUFFER_READY",
            BufferState::Used => "BUFFER_USED",
        }
    }
}

/// Puffer mit `N` Bytes Kapazität (`buffer_t`).
#[derive(Clone, PartialEq, Eq)]
pub struct Buffer<const N: usize> {
    mem: [u8; N],
    first: usize,
    used: usize,
    id: u8,
    kind: BufferType,
    state: BufferState,
}

impl<const N: usize> fmt::Debug for Buffer<N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Buffer")
            .field("size", &N)
            .field("kind", &self.kind)
            .field("state", &self.state)
            .field("id", &self.id)
            .field("first", &self.first)
            .field("used", &self.used)
            .finish()
    }
}

impl<const N: usize> Default for Buffer<N> {
    fn default() -> Self {
        Self::new(BufferType::Linear)
    }
}

impl<const N: usize> Buffer<N> {
    /// Leerer, genullter Puffer (`buffer_new` / `buffer_init`).
    pub const fn new(kind: BufferType) -> Self {
        assert!(N > 0 && N <= i16::MAX as usize, "Buffer: 0 < N <= 32767");
        Self {
            mem: [0; N],
            first: 0,
            used: 0,
            id: 0,
            kind,
            state: BufferState::Ready,
        }
    }

    /// Kapazität in Bytes (`size`).
    pub const fn size(&self) -> usize {
        N
    }

    /// Anzahl belegter Bytes (`buffer_used`).
    pub const fn used(&self) -> usize {
        self.used
    }

    /// `true`, wenn keine Daten enthalten sind.
    pub const fn is_empty(&self) -> bool {
        self.used == 0
    }

    /// Anzahl freier Bytes (`buffer_writeable`).
    pub const fn writeable(&self) -> usize {
        N - self.used
    }

    /// Index des ersten gültigen Bytes (nur beim Ring von Bedeutung).
    pub const fn first(&self) -> usize {
        self.first
    }

    /// Speicherorganisation.
    pub const fn kind(&self) -> BufferType {
        self.kind
    }

    /// Belegungszustand.
    pub const fn state(&self) -> BufferState {
        self.state
    }

    /// `true`, wenn der Puffer Daten enthält bzw. vergeben ist (`buffer_is_used`).
    pub const fn is_used(&self) -> bool {
        matches!(self.state, BufferState::Used)
    }

    /// Markiert den Puffer als vergeben, z.B. durch einen [`BufferPool`](crate::buffer_pool::BufferPool).
    pub fn claim(&mut self) {
        self.state = BufferState::Used;
    }

    /// Kennung, z.B. der Index im [`BufferPool`](crate::buffer_pool::BufferPool).
    pub const fn id(&self) -> u8 {
        self.id
    }

    /// Setzt die Kennung.
    pub const fn set_id(&mut self, id: u8) {
        self.id = id;
    }

    /// Gesamter Speicher inkl. ungültiger Bytes.
    pub const fn raw(&self) -> &[u8; N] {
        &self.mem
    }

    /// Nullt den Speicher und leert den Puffer; `id` bleibt (`buffer_reset`).
    pub fn reset(&mut self) {
        self.mem = [0; N];
        self.first = 0;
        self.used = 0;
        self.state = BufferState::Ready;
    }

    /// Leert den Puffer, ohne den Speicher zu nullen (`buffer_clear`).
    /// Beim Ring wird `first` hinter die verworfenen Daten geschoben.
    pub fn clear(&mut self) {
        self.first = match self.kind {
            BufferType::Linear => 0,
            BufferType::Ring => (self.first + self.used) % N,
        };
        self.used = 0;
        self.state = BufferState::Ready;
    }

    /// Gültige Daten als zwei Slices (zweiter Teil nur beim Umbruch im Ring).
    pub fn as_slices(&self) -> (&[u8], &[u8]) {
        let end = self.first + self.used;
        if end <= N {
            (&self.mem[self.first..end], &[])
        } else {
            (&self.mem[self.first..], &self.mem[..end - N])
        }
    }

    /// Zusammenhängender Teil der Daten ab `first` bis höchstens zum Ende
    /// des Speichers (`buffer_get_till_end`). Nach der Verarbeitung (z.B.
    /// DMA/USB) mit [`consume`](Self::consume) freigeben.
    pub fn contiguous(&self) -> &[u8] {
        self.as_slices().0
    }

    /// Verwirft die ersten `n` Bytes (höchstens [`used`](Self::used)).
    pub fn consume(&mut self, n: usize) -> usize {
        let n = n.min(self.used);
        match self.kind {
            BufferType::Linear => {
                self.mem.copy_within(n..self.used, 0);
                self.first = 0;
            }
            BufferType::Ring => self.first = (self.first + n) % N,
        }
        self.used -= n;
        // Wie in C: nur ein Lesen, das den Puffer leert, gibt ihn frei. Ein
        // frisch vergebener, leerer Puffer bleibt Used.
        if n > 0 && self.used == 0 {
            self.state = BufferState::Ready;
        }
        n
    }

    /// Hängt `data` an (`buffer_set`). Leere Daten oder zu wenig Platz
    /// ergeben einen Fehler, der Puffer bleibt dann unverändert.
    pub fn set(&mut self, data: &[u8]) -> EmResult {
        if data.is_empty() || data.len() > self.writeable() {
            return Err(EmError::OutOfRange);
        }
        let pos = (self.first + self.used) % N;
        let to_end = N - pos;
        if data.len() <= to_end {
            self.mem[pos..pos + data.len()].copy_from_slice(data);
        } else {
            self.mem[pos..].copy_from_slice(&data[..to_end]);
            self.mem[..data.len() - to_end].copy_from_slice(&data[to_end..]);
        }
        self.used += data.len();
        self.state = BufferState::Used;
        Ok(())
    }

    /// Entfernt das zuletzt angehängte Byte (z.B. für Backspace).
    pub fn pop(&mut self) -> Option<u8> {
        if self.used == 0 {
            return None;
        }
        let c = self.mem[(self.first + self.used - 1) % N];
        self.used -= 1;
        if self.used == 0 {
            self.state = BufferState::Ready;
        }
        Some(c)
    }

    /// Hängt ein einzelnes Byte an (`buffer_add_char`).
    pub fn push(&mut self, byte: u8) -> EmResult {
        self.set(&[byte])
    }

    /// Liest bis zu `out.len()` Bytes und entfernt sie aus dem Puffer
    /// (`buffer_get`). Liefert die Anzahl gelesener Bytes (0 wenn leer).
    pub fn get(&mut self, out: &mut [u8]) -> usize {
        let (a, b) = self.as_slices();
        let n = out.len().min(self.used);
        let na = n.min(a.len());
        out[..na].copy_from_slice(&a[..na]);
        out[na..n].copy_from_slice(&b[..n - na]);
        self.consume(n)
    }

    /// Verschiebt alle Daten ans Ende von `to` und leert `self`
    /// (`buffer_transfer`). Hat `to` zu wenig Platz, wird nichts verändert.
    pub fn transfer_to<const M: usize>(&mut self, to: &mut Buffer<M>) -> EmResult {
        if self.used > to.writeable() {
            return Err(EmError::OutOfRange);
        }
        let (a, b) = self.as_slices();
        for part in [a, b] {
            if !part.is_empty() {
                to.set(part)?;
            }
        }
        self.used = 0;
        self.first = 0;
        self.state = BufferState::Ready;
        Ok(())
    }

    /// Wendet `f` auf jedes gültige Byte an.
    fn for_each_mut(&mut self, mut f: impl FnMut(&mut u8)) {
        for i in 0..self.used {
            f(&mut self.mem[(self.first + i) % N]);
        }
    }

    /// Ersetzt `'\r'` und `'\n'` in den Daten durch 0 (`buffer_strip`).
    pub fn strip(&mut self) {
        let nl = NL.as_bytes();
        self.for_each_mut(|c| {
            if nl.contains(c) {
                *c = 0;
            }
        });
    }

    /// Wandelt `A`..`Z` in den Daten in Kleinbuchstaben um (`buffer_tolower`).
    pub fn to_lower(&mut self) {
        self.for_each_mut(|c| c.make_ascii_lowercase());
    }

    /// Ausgabe aller Felder und des Speichers (`buffer_print`).
    pub fn write_to<W: fmt::Write>(&self, w: &mut W, title: Option<&str>) -> fmt::Result {
        if let Some(t) = title {
            write!(w, "{t}{NL}")?;
        }
        write!(w, "size                = {N}{NL}")?;
        write!(w, "id                  = {}{NL}", self.id)?;
        write!(w, "buffer first        = {}{NL}", self.first)?;
        write!(w, "buffer used         = {}{NL}", self.used)?;
        write!(w, "buffer writable     = {}{NL}", self.writeable())?;
        write!(w, "Buffer state is     = {}{NL}", self.state.as_str())?;
        write!(w, "Buffer type is      = {}{NL}", self.kind.as_str())?;
        print_buffer(w, &self.mem, Some("Full content"))
    }
}

/// Formatierte Ausgabe direkt in den Puffer (ersetzt `snprintf` + `buffer_set`).
/// Passt ein Teil nicht mehr hinein, wird er verworfen und
/// [`fmt::Error`] geliefert.
impl<const N: usize> fmt::Write for Buffer<N> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        if s.is_empty() {
            return Ok(());
        }
        self.set(s.as_bytes()).map_err(|_| fmt::Error)
    }
}

// ---------------------------------------------------------------------------
// Tests (Portierung von buffer_test.cpp, Teil buffer)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::string::String;
    use std::vec::Vec;

    const SIZE: usize = 48;
    type Buf = Buffer<SIZE>;

    fn ref_data() -> [u8; 96] {
        core::array::from_fn(|i| b'0'.wrapping_add(i as u8))
    }

    fn ring_data() -> [u8; 96] {
        core::array::from_fn(|i| i as u8)
    }

    /// Verschiebt `first` über die API auf `off` und lässt den Ring leer.
    fn ring_seek(b: &mut Buf, off: usize) {
        if off == 0 {
            return;
        }
        b.set(&ring_data()[..off]).unwrap();
        let mut tmp = [0u8; SIZE];
        assert_eq!(b.get(&mut tmp[..off]), off);
        assert_eq!((b.first(), b.used()), (off, 0));
    }

    // --- Linear ---
    #[test]
    fn new_buffer() {
        let b = Buf::new(BufferType::Linear);
        assert!(b.raw().iter().all(|&c| c == 0));
        assert_eq!(b.used(), 0);
        assert_eq!(b.state(), BufferState::Ready);
        assert_eq!(b.size(), SIZE);
        assert_eq!(b.writeable(), SIZE);
    }

    #[test]
    fn set_and_read_back() {
        let r = ref_data();
        let mut b = Buf::new(BufferType::Linear);
        b.set(&r[..SIZE]).unwrap();
        assert_eq!(&b.raw()[..], &r[..SIZE]);
        assert_eq!(b.used(), SIZE);
        assert_eq!(b.state(), BufferState::Used);
        let mut out = [0u8; SIZE];
        assert_eq!(b.get(&mut out), SIZE);
        assert_eq!(out, r[..SIZE]);
        assert_eq!(b.state(), BufferState::Ready);
        assert_eq!(b.used(), 0);
    }

    #[test]
    fn append_string() {
        let s = b"Hello World";
        let mut b = Buf::new(BufferType::Linear);
        for (i, &c) in s.iter().enumerate() {
            b.push(c).unwrap();
            assert_eq!(b.used(), i + 1);
            assert_eq!(b.contiguous(), &s[..=i]);
        }
    }

    #[test]
    fn set_rejects_empty_and_oversize() {
        let r = ref_data();
        let mut b = Buf::new(BufferType::Linear);
        assert_eq!(b.set(&[]), Err(EmError::OutOfRange));
        assert_eq!(b.set(&r[..SIZE + 1]), Err(EmError::OutOfRange));
        assert_eq!(b.used(), 0);
        assert_eq!(b.state(), BufferState::Ready);
    }

    #[test]
    fn get_empty_out_or_empty_buffer() {
        let r = ref_data();
        let mut b = Buf::new(BufferType::Linear);
        let mut out = [0u8; 8];
        assert_eq!(b.get(&mut out), 0);
        b.set(&r[..16]).unwrap();
        assert_eq!(b.get(&mut []), 0);
        assert_eq!(b.used(), 16);
    }

    #[test]
    fn linear_partial_get_keeps_fifo_order() {
        let r = ref_data();
        let mut b = Buf::new(BufferType::Linear);
        b.set(&r[..16]).unwrap();
        let mut out = [0u8; 8];
        assert_eq!(b.get(&mut out), 8);
        assert_eq!(out, r[..8]);
        b.set(&r[16..20]).unwrap();
        let mut out = [0u8; 12];
        assert_eq!(b.get(&mut out), 12);
        assert_eq!(out, r[8..20]);
    }

    #[test]
    fn reset_wipes_data() {
        let r = ref_data();
        let mut b = Buf::new(BufferType::Ring);
        b.set_id(7);
        ring_seek(&mut b, 5);
        b.set(&r[..16]).unwrap();
        b.reset();
        assert_eq!((b.used(), b.first(), b.id()), (0, 0, 7));
        assert_eq!(b.state(), BufferState::Ready);
        assert_eq!(b.writeable(), SIZE);
        assert!(b.raw().iter().all(|&c| c == 0));
    }

    #[test]
    fn clear_keeps_data_and_advances_first_in_ring() {
        let r = ring_data();
        let mut b = Buf::new(BufferType::Ring);
        b.set(&r[..16]).unwrap();
        b.clear();
        assert_eq!((b.used(), b.first()), (0, 16));
        assert_eq!(b.state(), BufferState::Ready);
        assert_eq!(b.writeable(), SIZE);
        assert_eq!(&b.raw()[..16], &r[..16]);

        let mut l = Buf::new(BufferType::Linear);
        l.set(&r[..16]).unwrap();
        l.clear();
        assert_eq!((l.used(), l.first()), (0, 0));
    }

    #[test]
    fn to_lower_and_strip() {
        let mut b = Buf::new(BufferType::Ring);
        ring_seek(&mut b, 44); // Daten brechen um
        b.set(b"AbC-xYz 09\r\n").unwrap();
        b.to_lower();
        b.strip();
        let mut out = [0u8; 12];
        b.get(&mut out);
        assert_eq!(&out, b"abc-xyz 09\0\0");
    }

    #[test]
    fn fmt_write() {
        use core::fmt::Write;
        let mut b = Buffer::<8>::new(BufferType::Linear);
        write!(b, "{}-{}", 12, 34).unwrap();
        assert_eq!(b.contiguous(), b"12-34");
        assert!(write!(b, "toolong").is_err());
        assert_eq!(b.contiguous(), b"12-34");
    }

    #[test]
    fn print_contains_fields() {
        let mut b = Buf::new(BufferType::Ring);
        b.set(b"AB").unwrap();
        let mut s = String::new();
        b.write_to(&mut s, Some("T")).unwrap();
        assert!(s.starts_with("T\r\nsize                = 48\r\n"));
        assert!(s.contains("Buffer state is     = BUFFER_USED"));
        assert!(s.contains("Buffer type is      = RING"));
        assert!(s.contains("0x0000: 41 42 00"));
    }

    // --- Ring ---
    #[test]
    fn ring_partial_get_keeps_remainder() {
        let w = ring_data();
        let mut b = Buf::new(BufferType::Ring);
        b.set(&w[..16]).unwrap();
        let mut out = [0u8; 8];
        assert_eq!(b.get(&mut out), 8);
        assert_eq!(out, w[..8]);
        assert_eq!(b.used(), 8);
        assert_eq!(b.state(), BufferState::Used);
        assert_eq!(b.get(&mut out), 8);
        assert_eq!(out, w[8..16]);
        assert_eq!(b.state(), BufferState::Ready);
    }

    #[test]
    fn ring_wrap_write_and_read() {
        let w = ring_data();
        let mut b = Buf::new(BufferType::Ring);
        ring_seek(&mut b, SIZE / 4);
        b.set(&w[..SIZE / 2]).unwrap();
        b.set(&w[SIZE / 2..SIZE]).unwrap();
        assert_eq!(b.used(), SIZE);
        let (x, y) = b.as_slices();
        assert_eq!((x.len(), y.len()), (SIZE - SIZE / 4, SIZE / 4));
        let mut out = [0u8; SIZE];
        assert_eq!(b.get(&mut out), SIZE);
        assert_eq!(out, w[..SIZE]);
    }

    #[test]
    fn ring_round_trip_all_offsets_and_lengths() {
        let w = ring_data();
        for off in 0..SIZE {
            for len in 1..=SIZE {
                let mut b = Buf::new(BufferType::Ring);
                ring_seek(&mut b, off);
                b.set(&w[..len]).unwrap();
                let mut out = [0u8; SIZE];
                assert_eq!(b.get(&mut out), len, "off={off} len={len}");
                assert_eq!(out[..len], w[..len], "off={off} len={len}");
            }
        }
    }

    #[test]
    fn ring_fill_to_capacity_at_every_offset() {
        let w = ring_data();
        for off in 0..SIZE {
            let mut b = Buf::new(BufferType::Ring);
            ring_seek(&mut b, off);
            b.set(&w[..SIZE]).unwrap();
            assert_eq!(b.writeable(), 0);
            assert_eq!(b.set(&w[..1]), Err(EmError::OutOfRange));
            let mut out = [0u8; SIZE];
            assert_eq!(b.get(&mut out), SIZE);
            assert_eq!(out, w[..SIZE], "off={off}");
            assert_eq!(b.state(), BufferState::Ready);
        }
    }

    #[test]
    fn ring_streaming_fifo_order() {
        let mut b = Buf::new(BufferType::Ring);
        let (mut next_w, mut next_r) = (0u8, 0u8);
        let (mut written, mut read) = (0usize, 0usize);
        let mut step = 0usize;
        while read < 5000 {
            step += 1;
            let w = (step * 7 % 13 + 1).min(b.writeable());
            if w > 0 {
                let chunk: Vec<u8> = (0..w)
                    .map(|_| {
                        next_w = next_w.wrapping_add(1);
                        next_w
                    })
                    .collect();
                b.set(&chunk).unwrap();
                written += w;
            }
            let mut tmp = [0u8; 16];
            let r = (step * 5 % 11 + 1).min(b.used());
            assert_eq!(b.get(&mut tmp[..r]), r);
            for &c in &tmp[..r] {
                next_r = next_r.wrapping_add(1);
                assert_eq!(c, next_r, "stream position {read}");
                read += 1;
            }
        }
        assert!(written >= read);
    }

    #[test]
    fn contiguous_is_clamped_at_wrap() {
        let w = ring_data();
        let mut b = Buf::new(BufferType::Ring);
        ring_seek(&mut b, 40);
        b.set(&w[..16]).unwrap();
        assert_eq!(b.contiguous(), &w[..8]);
        assert_eq!(Buf::new(BufferType::Ring).contiguous(), &[] as &[u8]);
    }

    #[test]
    fn log_lines_through_contiguous_survive_many_wraps() {
        let line = b"0007831764: Do send         (c:21749, 1,  7)";
        let mut b = Buffer::<1024>::new(BufferType::Ring);
        let (mut produced, mut consumed) = (Vec::new(), Vec::new());
        for _ in 0..500 {
            if b.writeable() >= line.len() {
                b.set(line).unwrap();
                produced.extend_from_slice(line);
            }
            let chunk = b.contiguous();
            assert!(chunk.len() <= 1024 - b.first());
            consumed.extend_from_slice(chunk);
            let n = chunk.len();
            assert_eq!(b.consume(n), n);
        }
        while !b.is_empty() {
            consumed.extend_from_slice(b.contiguous());
            b.consume(usize::MAX);
        }
        assert!(!consumed.contains(&0));
        assert_eq!(consumed, produced);
    }

    // --- transfer ---
    #[test]
    fn transfer_all_combinations() {
        let w = ring_data();
        for from_kind in [BufferType::Linear, BufferType::Ring] {
            for to_kind in [BufferType::Linear, BufferType::Ring] {
                let mut from = Buf::new(from_kind);
                let mut to = Buffer::<32>::new(to_kind);
                if from_kind == BufferType::Ring {
                    ring_seek(&mut from, 40); // Quelle bricht um
                }
                to.set(&w[..4]).unwrap();
                from.set(&w[4..24]).unwrap();
                from.transfer_to(&mut to).unwrap();
                assert!(from.is_empty() && from.state() == BufferState::Ready);
                let mut out = [0u8; 32];
                assert_eq!(to.get(&mut out), 24);
                assert_eq!(out[..24], w[..24], "{from_kind:?} -> {to_kind:?}");
            }
        }
    }

    #[test]
    fn transfer_is_transactional() {
        let w = ring_data();
        let mut from = Buf::new(BufferType::Linear);
        let mut to = Buffer::<8>::new(BufferType::Linear);
        from.set(&w[..9]).unwrap();
        assert_eq!(from.transfer_to(&mut to), Err(EmError::OutOfRange));
        assert_eq!(from.used(), 9);
        assert!(to.is_empty());
        let mut empty = Buf::new(BufferType::Ring);
        assert_eq!(empty.transfer_to(&mut to), Ok(()));
    }
}
