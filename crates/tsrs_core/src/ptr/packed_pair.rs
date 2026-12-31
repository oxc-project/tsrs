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
pub enum First<'a, 'b, A, C, D> {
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

/// A typed optional borrow and one independent bit. Both values are
/// immutable, so an object can share them without an atomic load.
pub struct MarkedPointer<'a, T>(ChoiceBits<'a, T, T>);

impl<T> Default for MarkedPointer<'_, T> {
    fn default() -> Self {
        Self::new(None, false)
    }
}
impl<'a, T> MarkedPointer<'a, T> {
    #[inline]
    pub fn new(value: Option<P<'a, T>>, marked: bool) -> Self {
        let choice =
            if marked { PointerChoice::Second(value) } else { PointerChoice::First(value) };
        Self(choice.pack())
    }
    #[inline]
    pub fn get(&self) -> Option<P<'a, T>> {
        match PointerChoice::unpack(self.0) {
            PointerChoice::First(value) | PointerChoice::Second(value) => value,
        }
    }
    #[inline]
    pub fn marked(&self) -> bool {
        matches!(PointerChoice::unpack(self.0), PointerChoice::Second(_))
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

// An eight-way link occupies one word when all targets have eight-byte alignment.
// Keep the compact representation private to the cell storage.
macro_rules! variants {
    ($($name:ident),+) => {
        /// An arena handle to one of eight types with at least eight-byte alignment.
        pub enum PointerVariants<'a, $($name),+> {
            $($name(P<'a, $name>),)+
        }
        impl<$($name),+> Copy for PointerVariants<'_, $($name),+> {}
        impl<$($name),+> Clone for PointerVariants<'_, $($name),+> {
            #[inline]
            fn clone(&self) -> Self { *self }
        }

        #[derive(enum_ptr::EnumPtr)]
        #[enum_ptr(copy)]
        #[repr(C, usize)]
        pub enum Variants<'a, $($name),+> {
            $($name(&'a $name),)+
        }
        impl<$($name),+> Copy for Variants<'_, $($name),+> {}
        impl<$($name),+> Clone for Variants<'_, $($name),+> {
            #[inline]
            fn clone(&self) -> Self { *self }
        }
        type VariantsWord<'a, $($name),+> = enum_ptr::Compact<Variants<'a, $($name),+>>;
        impl<'a, $($name),+> PointerVariants<'a, $($name),+> {
            #[inline]
            fn pack(self) -> VariantsWord<'a, $($name),+> {
                match self {
                    $(Self::$name(p) => Variants::$name(p.into_ref()),)+
                }.into()
            }
            #[inline]
            fn unpack(bits: VariantsWord<'a, $($name),+>) -> Self {
                match bits.extract() {
                    $(Variants::$name(p) => Self::$name(P(p)),)+
                }
            }
        }
        impl<'a, $($name),+> crate::frozen::SharedValue for PointerVariants<'a, $($name),+> {
            type Storage = <VariantsWord<'a, $($name),+> as crate::frozen::SharedValue>::Storage;
            #[inline]
            fn store_new(self) -> Self::Storage {
                self.pack().store_new()
            }
            #[inline]
            fn load_from(cell: &Self::Storage) -> Self {
                Self::unpack(VariantsWord::load_from(cell))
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
    }
}
variants!(A, B, C, D, E, F, G, H);

/// One of four typed links and an independent marker. The first two
/// alternatives can be absent. Each target requires eight-byte alignment.
pub enum MarkedChoice<'a, A, B, C, D> {
    First(Option<P<'a, A>>, bool),
    Second(Option<P<'a, B>>, bool),
    Third(P<'a, C>, bool),
    Fourth(P<'a, D>, bool),
}
impl<A, B, C, D> Copy for MarkedChoice<'_, A, B, C, D> {}
impl<A, B, C, D> Clone for MarkedChoice<'_, A, B, C, D> {
    #[inline]
    fn clone(&self) -> Self {
        *self
    }
}

#[derive(enum_ptr::EnumPtr)]
#[enum_ptr(copy)]
#[repr(C, usize)]
pub enum ChoiceTag<'a, A, B, C, D> {
    Left(Option<&'a A>),
    LeftMarked(Option<&'a A>),
    Right(Option<&'a B>),
    RightMarked(Option<&'a B>),
    Three(&'a C),
    ThreeMarked(&'a C),
    Four(&'a D),
    FourMarked(&'a D),
}
impl<A, B, C, D> Copy for ChoiceTag<'_, A, B, C, D> {}
impl<A, B, C, D> Clone for ChoiceTag<'_, A, B, C, D> {
    #[inline]
    fn clone(&self) -> Self {
        *self
    }
}

type MarkedWord<'a, A, B, C, D> = enum_ptr::Compact<ChoiceTag<'a, A, B, C, D>>;
impl<'a, A, B, C, D> MarkedChoice<'a, A, B, C, D> {
    #[inline]
    fn pack(self) -> MarkedWord<'a, A, B, C, D> {
        match self {
            Self::Third(p, false) => ChoiceTag::Three(p.into_ref()),
            Self::Third(p, true) => ChoiceTag::ThreeMarked(p.into_ref()),
            Self::Fourth(p, false) => ChoiceTag::Four(p.into_ref()),
            Self::Fourth(p, true) => ChoiceTag::FourMarked(p.into_ref()),
            Self::First(p, false) => ChoiceTag::Left(p.map(P::into_ref)),
            Self::First(p, true) => ChoiceTag::LeftMarked(p.map(P::into_ref)),
            Self::Second(p, false) => ChoiceTag::Right(p.map(P::into_ref)),
            Self::Second(p, true) => ChoiceTag::RightMarked(p.map(P::into_ref)),
        }
        .into()
    }
    #[inline]
    fn unpack(bits: MarkedWord<'a, A, B, C, D>) -> Self {
        match bits.extract() {
            ChoiceTag::Three(p) => Self::Third(P(p), false),
            ChoiceTag::ThreeMarked(p) => Self::Third(P(p), true),
            ChoiceTag::Four(p) => Self::Fourth(P(p), false),
            ChoiceTag::FourMarked(p) => Self::Fourth(P(p), true),
            ChoiceTag::Left(p) => Self::First(p.map(P), false),
            ChoiceTag::LeftMarked(p) => Self::First(p.map(P), true),
            ChoiceTag::Right(p) => Self::Second(p.map(P), false),
            ChoiceTag::RightMarked(p) => Self::Second(p.map(P), true),
        }
    }
}
impl<'a, A, B, C, D> crate::frozen::SharedValue for MarkedChoice<'a, A, B, C, D> {
    type Storage = <MarkedWord<'a, A, B, C, D> as crate::frozen::SharedValue>::Storage;
    #[inline]
    fn store_new(self) -> Self::Storage {
        self.pack().store_new()
    }
    #[inline]
    fn load_from(cell: &Self::Storage) -> Self {
        Self::unpack(MarkedWord::load_from(cell))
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

// A short array keeps its own address. On 32-bit targets the array
// itself may only have four-byte alignment, so tag a descriptor instead.
#[cfg(target_pointer_width = "64")]
pub type FixedArray<'a, T, const N: usize> = [P<'a, T>; N];
#[cfg(target_pointer_width = "32")]
#[repr(align(8))]
pub struct FixedArray<'a, T, const N: usize>(&'a [P<'a, T>; N]);

impl<'a, T: Sync, const N: usize> P<'a, FixedArray<'a, T, N>> {
    #[inline]
    pub fn borrow_array(db: &'a crate::arena::Graph<impl Sized>, array: &'a [P<'a, T>; N]) -> Self {
        #[cfg(target_pointer_width = "32")]
        {
            P::new(db, FixedArray(array))
        }
        #[cfg(target_pointer_width = "64")]
        {
            let _ = db;
            P(array)
        }
    }
    #[inline]
    pub fn array(self) -> &'a [P<'a, T>; N] {
        #[cfg(target_pointer_width = "32")]
        {
            self.into_ref().0
        }
        #[cfg(target_pointer_width = "64")]
        {
            self.into_ref()
        }
    }
}

/// One of three arena records. Two low tag bits require four-byte alignment.
pub enum PointerTriple<'a, A, B, C> {
    First(Option<P<'a, A>>),
    Second(P<'a, B>),
    Third(P<'a, C>),
}
impl<A, B, C> Copy for PointerTriple<'_, A, B, C> {}
impl<A, B, C> Clone for PointerTriple<'_, A, B, C> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<A, B, C> Default for PointerTriple<'_, A, B, C> {
    fn default() -> Self {
        Self::First(None)
    }
}
type TripleBits<'a, A, B, C> = enum_ptr::Compact<First<'a, 'a, A, B, C>>;

impl<'a, A, B, C> PointerTriple<'a, A, B, C> {
    #[inline]
    fn pack(self) -> TripleBits<'a, A, B, C> {
        match self {
            Self::First(p) => First::Primary(p.map(P::into_ref)),
            Self::Second(p) => First::Secondary(Some(p.into_ref())),
            Self::Third(p) => First::Indirect(p.into_ref()),
        }
        .into()
    }
    #[inline]
    fn unpack(bits: TripleBits<'a, A, B, C>) -> Self {
        match bits.extract() {
            First::Primary(p) => Self::First(p.map(super::ArenaPtr)),
            First::Secondary(Some(p)) => Self::Second(super::ArenaPtr(p)),
            First::Secondary(None) => unreachable!(),
            First::Indirect(p) => Self::Third(super::ArenaPtr(p)),
        }
    }
}
impl<'a, A, B, C> crate::frozen::SharedValue for PointerTriple<'a, A, B, C> {
    type Storage = <TripleBits<'a, A, B, C> as crate::frozen::SharedValue>::Storage;
    #[inline]
    fn store_new(self) -> Self::Storage {
        self.pack().store_new()
    }
    #[inline]
    fn load_from(cell: &Self::Storage) -> Self {
        Self::unpack(TripleBits::load_from(cell))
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

/// One of four arena records. Two low tag bits require four-byte alignment.
pub enum PointerQuad<'a, A, B, C, D> {
    First(Option<P<'a, A>>),
    Second(P<'a, B>),
    Third(P<'a, C>),
    Fourth(P<'a, D>),
}
impl<A, B, C, D> Copy for PointerQuad<'_, A, B, C, D> {}
impl<A, B, C, D> Clone for PointerQuad<'_, A, B, C, D> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<A, B, C, D> Default for PointerQuad<'_, A, B, C, D> {
    fn default() -> Self {
        Self::First(None)
    }
}

#[derive(enum_ptr::EnumPtr)]
#[enum_ptr(copy)]
#[repr(C, usize)]
pub enum Quad<'a, A, B, C, D> {
    Primary(Option<&'a A>),
    Secondary(&'a B),
    Third(&'a C),
    Fourth(&'a D),
}
impl<A, B, C, D> Copy for Quad<'_, A, B, C, D> {}
impl<A, B, C, D> Clone for Quad<'_, A, B, C, D> {
    fn clone(&self) -> Self {
        *self
    }
}
type QuadBits<'a, A, B, C, D> = enum_ptr::Compact<Quad<'a, A, B, C, D>>;

impl<'a, A, B, C, D> PointerQuad<'a, A, B, C, D> {
    #[inline]
    fn pack(self) -> QuadBits<'a, A, B, C, D> {
        match self {
            Self::First(p) => Quad::Primary(p.map(P::into_ref)),
            Self::Second(p) => Quad::Secondary(p.into_ref()),
            Self::Third(p) => Quad::Third(p.into_ref()),
            Self::Fourth(p) => Quad::Fourth(p.into_ref()),
        }
        .into()
    }
    #[inline]
    fn unpack(bits: QuadBits<'a, A, B, C, D>) -> Self {
        match bits.extract() {
            Quad::Primary(p) => Self::First(p.map(super::ArenaPtr)),
            Quad::Secondary(p) => Self::Second(super::ArenaPtr(p)),
            Quad::Fourth(p) => Self::Fourth(super::ArenaPtr(p)),
            Quad::Third(p) => Self::Third(super::ArenaPtr(p)),
        }
    }
}
impl<'a, A, B, C, D> crate::frozen::SharedValue for PointerQuad<'a, A, B, C, D> {
    type Storage = <QuadBits<'a, A, B, C, D> as crate::frozen::SharedValue>::Storage;
    #[inline]
    fn store_new(self) -> Self::Storage {
        self.pack().store_new()
    }
    #[inline]
    fn load_from(cell: &Self::Storage) -> Self {
        Self::unpack(QuadBits::load_from(cell))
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
