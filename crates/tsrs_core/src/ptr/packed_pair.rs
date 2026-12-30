//! Two typed pairs and an indirect form for links that need extra fields.

use super::ArenaPtr as P;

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

/// A pair retains the original handle types and lifetimes.
pub struct PackedPair<'a, 'b, A, B, C, D> {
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
        Self::pack(PairValue::Primary(None, None))
    }
}

impl<'a, 'b, A, B, C, D> PackedPair<'a, 'b, A, B, C, D> {
    #[inline]
    pub fn pack(value: PairValue<'a, 'b, A, B, C, D>) -> Self {
        Self { value }
    }

    #[inline]
    pub fn indirect(p: P<'b, D>) -> Self {
        Self::pack(PairValue::Indirect(p))
    }

    #[inline]
    pub fn unpack(self) -> PairValue<'a, 'b, A, B, C, D> {
        self.value
    }
}
