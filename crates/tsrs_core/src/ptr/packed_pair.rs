//! Typed alternatives for compact compiler links.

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

// Keep the tags in alignment bits when both records have known alignment.
// The two words are private and always written as a pair by a single checker.
#[derive(enum_ptr::EnumPtr)]
#[enum_ptr(copy)]
#[repr(C, usize)]
enum First<'a, 'b, A, C, D> {
    Primary(Option<&'a A>),
    Secondary(Option<&'b C>),
    Indirect(&'b D),
}

impl<A, C, D> Copy for First<'_, '_, A, C, D> {}
impl<A, C, D> Clone for First<'_, '_, A, C, D> {
    fn clone(&self) -> Self {
        *self
    }
}

#[derive(enum_ptr::EnumPtr)]
#[enum_ptr(copy)]
#[repr(C, usize)]
pub enum Second<'b, B, C> {
    Primary(Option<&'b B>),
    Secondary(Option<&'b C>),
}

impl<B, C> Copy for Second<'_, B, C> {}
impl<B, C> Clone for Second<'_, B, C> {
    fn clone(&self) -> Self {
        *self
    }
}

/// One optional pointer and a flag, or a record for a more complex state.
/// Both referents must have at least four-byte alignment.
pub struct FlaggedPointer<'a, T, U>(enum_ptr::Compact<First<'a, 'a, T, T, U>>);

impl<T, U> Copy for FlaggedPointer<'_, T, U> {}
impl<T, U> Clone for FlaggedPointer<'_, T, U> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T, U> Default for FlaggedPointer<'_, T, U> {
    fn default() -> Self {
        Self::direct(None, false)
    }
}

impl<'a, T, U> FlaggedPointer<'a, T, U> {
    #[inline]
    pub fn direct(value: Option<P<'a, T>>, flag: bool) -> Self {
        let value = value.map(P::into_ref);
        Self(if flag { First::Secondary(value) } else { First::Primary(value) }.into())
    }
    #[inline]
    pub fn indirect(value: P<'a, U>) -> Self {
        Self(First::Indirect(value.into_ref()).into())
    }
    #[inline]
    pub fn unpack(self) -> Result<(Option<P<'a, T>>, bool), P<'a, U>> {
        match self.0.extract() {
            First::Primary(p) => Ok((p.map(super::ArenaPtr), false)),
            First::Secondary(p) => Ok((p.map(super::ArenaPtr), true)),
            First::Indirect(other) => Err(super::ArenaPtr(other)),
        }
    }
}

/// Either of two optional handles. Unlike a single optional pointer, this
/// remembers which alternative to initialize even when both are absent.
pub enum PointerChoice<'a, A, B> {
    First(Option<P<'a, A>>),
    Second(Option<P<'a, B>>),
}
impl<A, B> Copy for PointerChoice<'_, A, B> {}
impl<A, B> Clone for PointerChoice<'_, A, B> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<A, B> Default for PointerChoice<'_, A, B> {
    fn default() -> Self {
        Self::First(None)
    }
}

type ChoiceBits<'a, A, B> = enum_ptr::Compact<Second<'a, A, B>>;
impl<'a, A, B> PointerChoice<'a, A, B> {
    #[inline]
    fn pack(self) -> ChoiceBits<'a, A, B> {
        match self {
            Self::First(p) => Second::Primary(p.map(P::into_ref)),
            Self::Second(p) => Second::Secondary(p.map(P::into_ref)),
        }
        .into()
    }
    #[inline]
    fn unpack(bits: ChoiceBits<'a, A, B>) -> Self {
        match bits.extract() {
            Second::Primary(p) => Self::First(p.map(super::ArenaPtr)),
            Second::Secondary(p) => Self::Second(p.map(super::ArenaPtr)),
        }
    }
}

impl<'a, A, B> crate::frozen::SharedValue for PointerChoice<'a, A, B> {
    type Storage = <ChoiceBits<'a, A, B> as crate::frozen::SharedValue>::Storage;
    #[inline]
    fn store_new(self) -> Self::Storage {
        self.pack().store_new()
    }
    #[inline]
    fn load_from(cell: &Self::Storage) -> Self {
        Self::unpack(ChoiceBits::load_from(cell))
    }
    #[inline]
    fn swap_into(self, cell: &Self::Storage) -> Self {
        Self::unpack(self.pack().swap_into(cell))
    }
    #[inline]
    fn store_into(self, cell: &Self::Storage) {
        self.pack().store_into(cell);
    }
}

// One of eight typed borrows. Matching these variants never reconstructs a
// pointer from an integer. The first two alternatives can also be empty.
// All referents must be eight-byte aligned.
pub enum LinkChoice<'a, 'b, A, B, C, D, E> {
    Target(Option<P<'a, A>>),
    Mapper(Option<P<'b, B>>),
    Containing(P<'b, C>),
    Name(P<'b, C>),
    Both(P<'b, D>),
    Mapped(P<'b, D>),
    Origin(P<'a, A>),
    Extra(P<'b, E>),
}

#[derive(enum_ptr::EnumPtr)]
#[enum_ptr(copy)]
#[repr(C, usize)]
enum LinkBits<'a, 'b, A, B, C, D, E> {
    Target(Option<&'a A>),
    Mapper(Option<&'b B>),
    Containing(&'b C),
    Name(&'b C),
    Both(&'b D),
    Mapped(&'b D),
    Origin(&'a A),
    Extra(&'b E),
}

pub struct PackedLink<'a, 'b, A, B, C, D, E>(enum_ptr::Compact<LinkBits<'a, 'b, A, B, C, D, E>>);
macro_rules! copy_link {
    ($name:ident) => {
        impl<A, B, C, D, E> Copy for $name<'_, '_, A, B, C, D, E> {}
        impl<A, B, C, D, E> Clone for $name<'_, '_, A, B, C, D, E> {
            #[inline]
            fn clone(&self) -> Self {
                *self
            }
        }
    };
}
copy_link!(LinkBits);
copy_link!(LinkChoice);
copy_link!(PackedLink);

impl<A, B, C, D, E> Default for PackedLink<'_, '_, A, B, C, D, E> {
    fn default() -> Self {
        Self::pack(LinkChoice::Target(None))
    }
}

impl<'a, 'b, A, B, C, D, E> PackedLink<'a, 'b, A, B, C, D, E> {
    #[inline]
    pub fn pack(value: LinkChoice<'a, 'b, A, B, C, D, E>) -> Self {
        Self(
            match value {
                LinkChoice::Target(p) => LinkBits::Target(p.map(P::into_ref)),
                LinkChoice::Mapper(p) => LinkBits::Mapper(p.map(P::into_ref)),
                LinkChoice::Containing(p) => LinkBits::Containing(p.into_ref()),
                LinkChoice::Name(p) => LinkBits::Name(p.into_ref()),
                LinkChoice::Both(p) => LinkBits::Both(p.into_ref()),
                LinkChoice::Mapped(p) => LinkBits::Mapped(p.into_ref()),
                LinkChoice::Origin(p) => LinkBits::Origin(p.into_ref()),
                LinkChoice::Extra(p) => LinkBits::Extra(p.into_ref()),
            }
            .into(),
        )
    }
    #[inline]
    pub fn unpack(self) -> LinkChoice<'a, 'b, A, B, C, D, E> {
        match self.0.extract() {
            LinkBits::Target(p) => LinkChoice::Target(p.map(P)),
            LinkBits::Mapper(p) => LinkChoice::Mapper(p.map(P)),
            LinkBits::Containing(p) => LinkChoice::Containing(P(p)),
            LinkBits::Name(p) => LinkChoice::Name(P(p)),
            LinkBits::Both(p) => LinkChoice::Both(P(p)),
            LinkBits::Mapped(p) => LinkChoice::Mapped(P(p)),
            LinkBits::Origin(p) => LinkChoice::Origin(P(p)),
            LinkBits::Extra(p) => LinkChoice::Extra(P(p)),
        }
    }
}

/// Two optional links to different graphs. Only simultaneous non-empty
/// links need their own record. The targets must be four-byte aligned.
pub struct SparsePair<'a: 'b, 'b, A, B>(
    crate::SharedCell<enum_ptr::Compact<First<'a, 'b, A, B, (P<'a, A>, P<'b, B>)>>>,
);

impl<A, B> Default for SparsePair<'_, '_, A, B> {
    fn default() -> Self {
        Self::with_first(None)
    }
}
impl<'a: 'b, 'b, A, B> SparsePair<'a, 'b, A, B> {
    #[inline]
    pub fn with_first(first: Option<P<'a, A>>) -> Self {
        Self(crate::SharedCell::new(First::Primary(first.map(P::into_ref)).into()))
    }
    #[inline]
    pub fn first(&self) -> Option<P<'a, A>> {
        match self.0.get().extract() {
            First::Primary(p) => p.map(super::ArenaPtr),
            First::Secondary(_) => None,
            First::Indirect(pair) => Some(pair.0),
        }
    }
    #[inline]
    pub fn second(&self) -> Option<P<'b, B>> {
        match self.0.get().extract() {
            First::Primary(_) => None,
            First::Secondary(p) => p.map(super::ArenaPtr),
            First::Indirect(pair) => Some(pair.1),
        }
    }
    #[inline]
    pub fn set(
        &self,
        db: &'b crate::arena::Graph<impl Sized>,
        first: Option<P<'a, A>>,
        second: Option<P<'b, B>>,
    ) {
        let pair = match (first, second) {
            (p, None) => First::Primary(p.map(P::into_ref)),
            (None, Some(q)) => First::Secondary(Some(q.into_ref())),
            (Some(p), Some(q)) => First::Indirect(db.local().alloc_ref_dropless((p, q))),
        };
        self.0.set(pair.into());
    }
}
