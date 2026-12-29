//! Two typed pairs and an indirect form for links that need extra fields.

use super::ArenaPtr as P;
#[cfg(compressed_ptrs)]
use std::{marker::PhantomData, num::NonZeroU32};

/// The primary pair can refer to two graphs with different lifetimes.
/// The secondary pair and the optional out-of-line record live in the second graph.
pub enum PairValue<'a, 'b, A, B, C, D> {
    Primary(Option<P<'a, A>>, Option<P<'b, B>>),
    Secondary(Option<P<'b, C>>, Option<P<'b, C>>),
    Indirect(P<'b, D>),
}

impl<A, B, C, D> Copy for PairValue<'_, '_, A, B, C, D> {}

impl<A, B, C, D> Clone for PairValue<'_, '_, A, B, C, D> {
    fn clone(&self) -> Self {
        *self
    }
}

/// Keeps both handle types and lifetimes. The only way to set the two
/// words is together from a typed variant. Plain handles stay references.
pub struct PackedPair<'a, 'b, A, B, C, D> {
    #[cfg(compressed_ptrs)]
    first: u32,
    #[cfg(compressed_ptrs)]
    second: u32,
    #[cfg(compressed_ptrs)]
    value: PhantomData<PairValue<'a, 'b, A, B, C, D>>,
    #[cfg(not(compressed_ptrs))]
    value: PairValue<'a, 'b, A, B, C, D>,
}

impl<A, B, C, D> Copy for PackedPair<'_, '_, A, B, C, D> {}

impl<A, B, C, D> Clone for PackedPair<'_, '_, A, B, C, D> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<A, B, C, D> Default for PackedPair<'_, '_, A, B, C, D> {
    fn default() -> Self {
        Self::pack(PairValue::Primary(None, None)).expect("empty primary pair fits")
    }
}

#[cfg(compressed_ptrs)]
const SECONDARY: u32 = 1 << 31;

impl<'a, 'b, A, B, C, D> PackedPair<'a, 'b, A, B, C, D> {
    /// The first word always carries a whole handle. In the second,
    /// reserve the high bit for the secondary variant and all ones for
    /// the indirect form. A caller can move a wide pair out of line.
    #[inline]
    #[cfg_attr(
        not(compressed_ptrs),
        expect(clippy::unnecessary_wraps, reason = "only compressed pairs need a wide fallback")
    )]
    pub fn pack(value: PairValue<'a, 'b, A, B, C, D>) -> Option<Self> {
        #[cfg(not(compressed_ptrs))]
        return Some(Self { value });
        #[cfg(compressed_ptrs)]
        {
            fn word<T>(p: Option<P<'_, T>>) -> u32 {
                p.map_or(0, |p| p.0.get())
            }
            let (first, second) = match value {
                PairValue::Primary(a, b) if word(b) < SECONDARY => (word(a), word(b)),
                PairValue::Secondary(a, b) if word(b) < SECONDARY - 1 => {
                    (word(a), word(b) | SECONDARY)
                }
                PairValue::Indirect(p) => (p.0.get(), u32::MAX),
                _ => return None,
            };
            Some(Self { first, second, value: PhantomData })
        }
    }

    #[inline]
    pub fn indirect(p: P<'b, D>) -> Self {
        Self::pack(PairValue::Indirect(p)).expect("indirect handle always fits")
    }

    #[inline]
    pub fn unpack(self) -> PairValue<'a, 'b, A, B, C, D> {
        #[cfg(not(compressed_ptrs))]
        return self.value;
        #[cfg(compressed_ptrs)]
        {
            // Each arm restores handles of the exact input types. The
            // discriminator never overlaps the bits of an inline handle.
            let first = NonZeroU32::new(self.first);
            let second = NonZeroU32::new(self.second & !SECONDARY);
            match self.second {
                u32::MAX => PairValue::Indirect(P(first.expect("indirect handle"), PhantomData)),
                n if n < SECONDARY => PairValue::Primary(
                    first.map(|p| P(p, PhantomData)),
                    second.map(|p| P(p, PhantomData)),
                ),
                _ => PairValue::Secondary(
                    first.map(|p| P(p, PhantomData)),
                    second.map(|p| P(p, PhantomData)),
                ),
            }
        }
    }
}
