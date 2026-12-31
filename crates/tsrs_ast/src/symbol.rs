use tsrs_core::ptr::record::Attached;

use std::hash::BuildHasher;
use std::sync::atomic::AtomicU32;

use rustc_hash::FxBuildHasher;
use tsrs_core::ptr::PointerSlice;
use tsrs_core::{FrozenCell, OwnedCell, P};

use crate::*;

// Symbol
//
// An ordinary symbol links to its declaration data in the same allocation.
// An instance uses the same slot to link to the original symbol and keeps
// its own flags, check flags and id. The owner's data holds a parent or a
// table record. Instances therefore never reserve a parent slot.
//
// The first declaration can also be the value declaration. Replacing
// that first element moves the value declaration into the tables.

#[repr(C, align(8))]
pub struct Symbol<'db> {
    origin: SymbolOrigin<'db>,
    fields: SymbolFields,
}

impl std::ops::Deref for Symbol<'_> {
    type Target = SymbolFields;
    #[inline]
    fn deref(&self) -> &SymbolFields {
        &self.fields
    }
}

#[doc(hidden)]
pub struct SymbolFields {
    pub flags: OwnedCell<SymbolFlags>,
    pub(crate) id: AtomicU32, // Low 31 bits for ordinary ids; high bit tags Go's reserved block range.
}

#[repr(C, align(8))]
pub struct SymbolData<'db> {
    // A table can store this symbol directly and cache a fingerprint of
    // its name. Aliases use a name proxy, leaving this key immutable.
    name: &'db str,
    // A single declaration borrows its slot. Appending replaces the list.
    declarations: OwnedCell<PointerSlice<'db, Node<'db>>>,
    target: OwnedCell<Target<'db>>,
}

impl<'db> SymbolData<'db> {
    #[inline]
    fn new(name: &'db str) -> Self {
        Self { name, declarations: OwnedCell::default(), target: OwnedCell::default() }
    }
}

pub type SymbolWithData<'db> = Attached<Symbol<'db>, SymbolData<'db>>;

struct SymbolOrigin<'db> {
    source: tsrs_core::SharedCell<Option<P<'db, SymbolWithData<'db>>>>,
    checks: OwnedCell<u32>,
    // A symbol's name cannot change. The hash and the private name-proxy
    // bit occupy the spare word next to the check flags on 64-bit hosts.
    #[cfg(target_pointer_width = "64")]
    key: u32,
}
impl<'db> SymbolOrigin<'db> {
    #[inline]
    fn source(&self) -> P<'db, SymbolWithData<'db>> {
        self.source.get().expect("unpublished symbol")
    }
}

/// Disjoint write cursors for checker-created symbols, including instances
/// that share the declarations of a previously published symbol.
#[derive(Default)]
pub struct SymbolBatches<'db> {
    owners: tsrs_core::arena::RecordBatch<'db, SymbolWithData<'db>>,
    instances: tsrs_core::arena::RecordBatch<'db, Symbol<'db>>,
}

type Target<'db> = tsrs_core::ptr::PointerPair<'db, Symbol<'db>, SymbolTables<'db>>;

#[derive(Default)]
pub struct SymbolTables<'db> {
    parent: OwnedCell<Option<P<'db, Symbol<'db>>>>,
    members: OwnedCell<Option<P<'db, SymbolTable<'db>>>>,
    exports: OwnedCell<Option<P<'db, SymbolTable<'db>>>>,
    export_symbol: OwnedCell<Option<P<'db, Symbol<'db>>>>,
    value_declaration: OwnedCell<Option<P<'db, Node<'db>>>>, // when it is not the first declaration
    // tsrs-only: a member list of one of the symbol's declarations that is parsed and bound on first use
    // (`lazylist`); `members` and `exports` force it first. Written by the binder of the file only.
    lazy: OwnedCell<Option<P<'db, crate::lazylist::LazyNodeList<'db>>>>,
}

pub const SHARED_DATA: u32 = 1 << 31;
/// The value declaration is the first declaration.
const TAG_VALUE_FIRST: u32 = 1 << 30;
/// Reserved alongside the two layout bits for check flag compatibility.
const TAG_TABLES: u32 = 1 << 29;
const LAYOUT_MASK: u32 = SHARED_DATA | TAG_TABLES | TAG_VALUE_FIRST;
const _: () = assert!(CheckFlags::all().bits() & LAYOUT_MASK == 0);
const _: () = assert!(std::mem::offset_of!(SymbolWithData, data) == std::mem::size_of::<Symbol>());
#[cfg(target_pointer_width = "64")]
const _: () = if !tsrs_core::sharedgraph::COMPILED_IN {
    assert!(size_of::<Symbol>() == 24);
    assert!(size_of::<SymbolWithData>() == 56);
};
#[cfg(target_pointer_width = "32")]
const _: () = if !tsrs_core::sharedgraph::COMPILED_IN {
    assert!(size_of::<Symbol>() == 16);
    assert!(size_of::<SymbolWithData>() == 32);
};

impl<'db> Symbol<'db> {
    /// Allocates a fresh symbol (Go `&ast.Symbol{Flags: flags, Name: name}`).
    pub fn new(db: crate::Db<'db>, flags: SymbolFlags, name: &'db str) -> P<'db, Symbol<'db>> {
        Self::new_with_check_flags(db, flags, name, CheckFlags::None)
    }

    /// Initialize checker flags in the same record as the symbol's declaration tags.
    pub fn new_with_check_flags(
        db: crate::Db<'db>,
        flags: SymbolFlags,
        name: &'db str,
        check_flags: CheckFlags,
    ) -> P<'db, Symbol<'db>> {
        Self::new_in(db, None, flags, name, check_flags)
    }

    #[inline]
    pub fn new_in(
        db: crate::Db<'db>,
        batches: Option<&SymbolBatches<'db>>,
        flags: SymbolFlags,
        name: &'db str,
        check_flags: CheckFlags,
    ) -> P<'db, Symbol<'db>> {
        assert_eq!(
            check_flags.bits() & LAYOUT_MASK,
            0,
            "check flags overlap the symbol layout tags"
        );
        let checks = check_flags.bits();
        let key = KeyPrint::of(hash_name(name)).0;
        let data = SymbolData::new(name);
        let s = if let Some(batches) = batches {
            let block = batches.owners.alloc(Self::owner_block(flags, data, checks, key), || {
                crate::storage::symbols(db).split().0
            });
            Self::publish(block)
        } else {
            Symbol::alloc(db.into(), flags, data, checks, key)
        };
        if tsrs_core::sharedgraph::on_seed_thread() {
            crate::get_symbol_id(s);
        }
        s
    }

    /// Snapshot a member for a transient object literal property.
    ///
    /// The name and declaration slice are immutable. Parent and value
    /// declaration updates must stay local to the new symbol.
    #[inline]
    pub fn new_property_in(
        db: crate::Db<'db>,
        batches: &SymbolBatches<'db>,
        member: P<'db, Symbol<'db>>,
        check_flags: CheckFlags,
    ) -> P<'db, Symbol<'db>> {
        assert_eq!(
            check_flags.bits() & LAYOUT_MASK,
            0,
            "check flags overlap the symbol layout tags"
        );
        let owner = member.origin.source();
        let source = &owner.data;
        let first = owner.header.origin.checks.get() & TAG_VALUE_FIRST;
        let (parent, other_value) = match source.target.get() {
            Target::Direct(parent) => (parent, None),
            Target::Indirect(tables) => (
                tables.parent.get(),
                if first == 0 { tables.value_declaration.get() } else { None },
            ),
        };
        let data = SymbolData {
            name: source.name,
            declarations: OwnedCell::new(source.declarations.get()),
            target: OwnedCell::new(Target::Direct(parent)),
        };
        #[cfg(target_pointer_width = "64")]
        let key = member.origin.key & !SymbolMapEntry::PROXY;
        #[cfg(target_pointer_width = "32")]
        let key = 0;
        let block = Self::owner_block(
            member.flags() | SymbolFlags::Property | SymbolFlags::Transient,
            data,
            check_flags.bits() | first,
            key,
        );
        let symbol =
            Self::publish(batches.owners.alloc(block, || crate::storage::symbols(db).split().0));
        if tsrs_core::sharedgraph::on_seed_thread() {
            crate::get_symbol_id(symbol);
        }
        if other_value.is_some() {
            symbol.set_value_declaration(db, other_value);
        }
        symbol
    }
    /// Construct a binder symbol with its first declaration and parent already
    /// installed. A new symbol cannot have lazy members or a prior value.
    pub fn new_declared(
        writer: impl Into<crate::FileWriter<'db>>,
        flags: SymbolFlags,
        name: &'db str,
        parent: Option<P<'db, Symbol<'db>>>,
        declaration: &'db P<'db, Node<'db>>,
    ) -> P<'db, Symbol<'db>> {
        Self::declared(writer.into(), flags, HashedName::new(name), parent, declaration)
    }

    fn declared(
        writer: crate::FileWriter<'db>,
        flags: SymbolFlags,
        key: HashedName<'db>,
        parent: Option<P<'db, Symbol<'db>>>,
        declaration: &'db P<'db, Node<'db>>,
    ) -> P<'db, Symbol<'db>> {
        let name = key.name;
        let data = SymbolData {
            declarations: OwnedCell::new(PointerSlice::single(declaration)),
            name,
            target: OwnedCell::new(Target::Direct(parent)),
        };
        let tags = if flags.intersects(SymbolFlags::Value) { TAG_VALUE_FIRST } else { 0 };
        let s = Symbol::alloc(writer, flags, data, tags, KeyPrint::of(key.hash).0);
        if tsrs_core::sharedgraph::on_seed_thread() {
            crate::get_symbol_id(s);
        }
        s
    }

    /// A symbol table's stand-in for `target` stored under `name`, another name than the target's (Go
    /// `SymbolFlagsNameProxy`). It is internal to `SymbolTable`, which returns `target` for it, and it gets no id: it
    /// is never seen outside the table. Its name and target borrow the same graph as the table.
    #[cold]
    #[inline(never)]
    fn new_name_proxy(
        db: crate::Db<'db>,
        name: &'db str,
        target: P<'db, Symbol<'db>>,
    ) -> P<'db, Symbol<'db>> {
        // Read back by SymbolMapEntry::proxy_target.
        let writer = db.into();
        Symbol::alloc(
            writer,
            SymbolFlags::NameProxy,
            SymbolData {
                target: OwnedCell::new(Target::Direct(Some(target))),
                ..SymbolData::new(name)
            },
            0,
            hash_name(name) | SymbolMapEntry::PROXY,
        )
    }

    #[inline]
    fn owner_block(
        flags: SymbolFlags,
        data: SymbolData<'db>,
        checks: u32,
        key: u32,
    ) -> SymbolWithData<'db> {
        #[cfg(target_pointer_width = "32")]
        let _ = key;
        Attached {
            header: Symbol {
                fields: SymbolFields { flags: OwnedCell::new(flags), id: AtomicU32::new(0) },
                origin: SymbolOrigin {
                    source: tsrs_core::SharedCell::default(),
                    checks: OwnedCell::new(checks),
                    #[cfg(target_pointer_width = "64")]
                    key,
                },
            },
            data,
        }
    }

    /// An ordinary data owner without an id.
    #[inline]
    fn alloc(
        writer: crate::FileWriter<'db>,
        flags: SymbolFlags,
        data: SymbolData<'db>,
        checks: u32,
        key: u32,
    ) -> P<'db, Symbol<'db>> {
        let block = Self::owner_block(flags, data, checks, key);
        let allocation = tsrs_core::shared_graph!(
            crate::storage::symbols(writer.db).split().0.alloc(block),
            writer.local.alloc_dropless(block)
        );
        Self::publish(allocation)
    }

    #[inline]
    fn publish(allocation: P<'db, SymbolWithData<'db>>) -> P<'db, Symbol<'db>> {
        let header = allocation.header();
        header.origin.source.set(Some(allocation));
        header
    }

    /// `new` with the links of the checker that makes the symbol in front of it (`links_offset`), `state` in them.
    #[inline]
    pub fn new_behind_links(flags: SymbolFlags, name: &'static str, state: u32) -> P<Symbol> {
        Symbol::alloc_behind(LinksRoom::new(state), flags, BEHIND_LINKS, name)
    }

    /// `new_behind_links` for a member of a mapped type, with its `MappedLinksRoom` in front of the `LinksRoom`.
    #[inline]
    pub fn new_behind_mapped_links(
        flags: SymbolFlags,
        name: &'static str,
        state: u32,
    ) -> P<Symbol> {
        let room = MemberRoom { mapped: MappedLinksRoom::default(), links: LinksRoom::new(state) };
        Symbol::alloc_behind(room, flags, BEHIND_LINKS | BEHIND_MAPPED_LINKS, name)
    }

    #[inline]
    fn alloc_behind<R: 'static>(
        room: R,
        flags: SymbolFlags,
        layout: u32,
        name: &'static str,
    ) -> P<Symbol> {
        if tsrs_core::sharedgraph::COMPILED_IN {
            return Symbol::new(flags, name); // a fork can't write to a symbol of the seed
        }
        let symbol = SymbolWithData::new(flags, layout, name);
        P::from_static(&P::new(BehindLinks { room, symbol }).get().symbol.symbol)
    }

    /// Where the `MappedLinksRoom` of a symbol of `new_behind_mapped_links` lies, in bytes from the symbol.
    #[inline]
    pub fn mapped_links_offset(&self) -> Option<isize> {
        (self.check_flags_and_kind.get() & BEHIND_MAPPED_LINKS != 0)
            .then_some(-(std::mem::size_of::<MemberRoom>() as isize))
    }

    /// Where the `LinksRoom` of a symbol lies, in bytes from the symbol. Only the symbols of the `…_behind_…` functions
    /// have one.
    #[inline]
    pub fn links_offset(&self) -> Option<isize> {
        (self.check_flags_and_kind.get() & BEHIND_LINKS != 0)
            .then_some(-(std::mem::size_of::<LinksRoom>() as isize))
    }

    /// A transient symbol with its own flags, check flags and id, sharing the source's data.
    /// Go `newSharedDataSymbol` stores the same `symbolData` pointer on both symbols.
    pub fn new_shared_data(db: crate::Db<'db>, source: P<'db, Symbol<'db>>) -> P<'db, Symbol<'db>> {
        Self::new_shared_data_with_flags(db, source, CheckFlags::None, CheckFlags::None)
    }

    /// Share the original data while copying selected check flags from the immediate source.
    pub fn new_shared_data_with_flags(
        db: crate::Db<'db>,
        source: P<'db, Symbol<'db>>,
        initial: CheckFlags,
        inherit: CheckFlags,
    ) -> P<'db, Symbol<'db>> {
        Self::new_shared_in(db, None, source, initial, inherit)
    }

    #[inline]
    pub fn new_shared_in(
        db: crate::Db<'db>,
        batches: Option<&SymbolBatches<'db>>,
        source: P<'db, Symbol<'db>>,
        initial: CheckFlags,
        inherit: CheckFlags,
    ) -> P<'db, Symbol<'db>> {
        let data = source.origin.source();
        let flags = initial | (source.check_flags() & inherit);
        assert_eq!(flags.bits() & LAYOUT_MASK, 0, "check flags overlap the symbol layout tags");
        let instance = Symbol {
            fields: SymbolFields {
                flags: OwnedCell::new(source.flags() | SymbolFlags::Transient),
                id: AtomicU32::new(0),
            },
            origin: SymbolOrigin {
                source: tsrs_core::SharedCell::new(Some(data)),
                checks: OwnedCell::new(SHARED_DATA | flags.bits()),
                #[cfg(target_pointer_width = "64")]
                key: source.origin.key,
            },
        };
        let writer = || crate::storage::symbols(db).split().1;
        let s = if let Some(batches) = batches {
            batches.instances.alloc(instance, writer)
        } else {
            writer().alloc(instance)
        };
        if tsrs_core::sharedgraph::on_seed_thread() {
            crate::get_symbol_id(s);
        }
    }

    #[inline]
    pub fn shares_data(&self) -> bool {
        self.origin.checks.get() & SHARED_DATA != 0
    }

    #[inline]
    fn data(&self) -> &'db SymbolData<'db> {
        &self.origin.source().into_ref().data
    }

    /// Nested instances always point at the original owner.
    #[inline]
    pub fn shared_data_owner(&self) -> Option<P<'db, Symbol<'db>>> {
        self.shares_data().then(|| self.origin.source().header())
    }

    #[inline]
    fn owner(&self) -> &Self {
        self.origin.source().header().into_ref()
    }

    #[inline]
    fn value_first(&self) -> bool {
        self.owner().origin.checks.get() & TAG_VALUE_FIRST != 0
    }

    #[inline]
    fn mark_first(&self, first: bool) {
        let checks = &self.owner().origin.checks;
        checks.set(if first {
            checks.get() | TAG_VALUE_FIRST
        } else {
            checks.get() & !TAG_VALUE_FIRST
        });
    }

    #[inline]
    pub fn flags(&self) -> SymbolFlags {
        self.flags.get()
    }
    #[inline]
    pub fn set_flags(&self, flags: SymbolFlags) {
        self.flags.set(flags);
    }
    #[inline]
    pub fn check_flags(&self) -> CheckFlags {
        CheckFlags::from_bits_retain(self.origin.checks.get() & !LAYOUT_MASK)
    }
    /// Updating semantic check flags preserves the ownership and declaration tags.
    #[inline]
    pub fn set_check_flags(&self, flags: CheckFlags) {
        assert_eq!(flags.bits() & LAYOUT_MASK, 0, "check flags overlap the symbol layout tags");
        let checks = &self.origin.checks;
        checks.set(flags.bits() | (checks.get() & LAYOUT_MASK));
    }
    #[inline]
    pub fn name(&self) -> &'db str {
        self.data().name
    }
    #[inline]
    pub fn declarations(&self) -> &'db [P<'db, Node<'db>>] {
        self.declaration_storage().get()
    }
    #[inline]
    pub fn declaration_storage(&self) -> PointerSlice<'db, Node<'db>> {
        self.data().declarations.get()
    }
    /// Go `symbol.Declarations = slices.Clone(declarations)`-like: stores a copy.
    #[inline]
    pub fn set_declarations(&self, db: crate::Db<'db>, declarations: &[P<'db, Node<'db>>]) {
        self.set_declarations_static(db, tsrs_core::alloc_slice(db, declarations));
    }
    /// Go `symbol.Declarations = declarations` (shares the slice).
    pub fn set_declarations_static(
        &self,
        db: crate::Db<'db>,
        declarations: &'db [P<'db, Node<'db>>],
    ) {
        self.replace_declarations(db, PointerSlice::new(db, declarations));
    }
    /// Copy the current immutable list, including its descriptor. Either
    /// symbol can later replace its declarations independently.
    #[inline]
    pub fn copy_declarations_from(&self, db: crate::Db<'db>, source: P<'db, Symbol<'db>>) {
        self.replace_declarations(db, source.declaration_storage());
    }
    #[inline]
    fn replace_declarations(&self, db: crate::Db<'db>, declarations: PointerSlice<'db, Node<'db>>) {
        let data = self.data();
        if self.value_first() {
            let value_declaration = data.declarations.get().get()[0];
            if declarations.get().first() != Some(&value_declaration) {
                self.mark_first(false);
                self.tables_for_write(db).value_declaration.set(Some(value_declaration));
            }
        }
        data.declarations.set(declarations);
    }
    /// Go `append(symbol.Declarations, declarations...)`.
    pub fn append_declarations(&self, db: crate::Db<'db>, declarations: &[P<'db, Node<'db>>]) {
        if declarations.is_empty() {
            return;
        }
        let current = self.declarations();
        if current.is_empty() {
            self.set_declarations(db, declarations);
            return;
        }
        let mut result = Vec::with_capacity(current.len() + declarations.len());
        result.extend_from_slice(current);
        result.extend_from_slice(declarations);
        self.set_declarations_static(db, tsrs_core::alloc_vec(db, result));
    }
    #[inline]
    pub fn value_declaration(&self) -> Option<P<'db, Node<'db>>> {
        if self.value_first() {
            return self.declarations().first().copied();
        }
        self.tables()?.value_declaration.get()
    }

    #[inline]
    pub fn declarations_and_value_declaration(
        &self,
    ) -> (&'db [P<'db, Node<'db>>], Option<P<'db, Node<'db>>>) {
        let declarations = self.declarations();
        let value = if self.value_first() {
            declarations.first().copied()
        } else {
            self.tables().and_then(|tables| tables.value_declaration.get())
        };
        (declarations, value)
    }

    pub fn set_value_declaration(
        &self,
        db: crate::Db<'db>,
        value_declaration: Option<P<'db, Node<'db>>>,
    ) {
        if value_declaration.is_some() && self.declarations().first().copied() == value_declaration
        {
            self.mark_first(true);
            if let Some(tables) = self.tables() {
                tables.value_declaration.set(None);
            }
            return;
        }
        self.mark_first(false);
        if value_declaration.is_some() || self.tables().is_some() {
            self.tables_for_write(db).value_declaration.set(value_declaration);
        }
    }
    #[inline]
    pub fn tables(&self) -> Option<P<'db, SymbolTables<'db>>> {
        match self.data().target.get() {
            Target::Direct(_) => None,
            Target::Indirect(tables) => Some(tables),
        }
    }

    #[inline]
    fn tables_for_write(&self, db: crate::Db<'db>) -> P<'db, SymbolTables<'db>> {
        let target = &self.data().target;
        let parent = match target.get() {
            Target::Direct(parent) => parent,
            Target::Indirect(tables) => return tables,
        };
        let tables =
            crate::store(db, SymbolTables { parent: OwnedCell::new(parent), ..Default::default() });
        target.set(Target::Indirect(tables));
        tables
    }

    #[inline]
    pub fn members(&self) -> Option<P<'db, SymbolTable<'db>>> {
        let t = self.tables()?;
        if let Some(lazy) = t.lazy.get() {
            lazy.ensure();
        }
        t.members.get()
    }
    #[inline]
    pub fn set_members(&self, db: crate::Db<'db>, members: Option<P<'db, SymbolTable<'db>>>) {
        if members.is_some() || self.tables().is_some() {
            self.tables_for_write(db).members.set(members);
        }
    }
    #[inline]
    pub fn exports(&self) -> Option<P<'db, SymbolTable<'db>>> {
        let t = self.tables()?;
        if let Some(lazy) = t.lazy.get()
            && lazy.fills_exports()
        {
            lazy.ensure();
        }
        t.exports.get()
    }

    /// The pending lazy member list of one of this symbol's declarations (`lazylist`), if any (forced or not).
    #[inline]
    pub fn lazy_list(&self) -> Option<P<'db, crate::lazylist::LazyNodeList<'db>>> {
        self.tables()?.lazy.get()
    }

    /// Binder: `list` (a member list of a declaration of this symbol) is bound on first use.
    pub fn set_lazy_list(
        &self,
        db: crate::Db<'db>,
        list: Option<P<'db, crate::lazylist::LazyNodeList<'db>>>,
    ) {
        if list.is_some() || self.tables().is_some() {
            self.tables_for_write(db).lazy.set(list);
        }
    }
    #[inline]
    pub fn set_exports(&self, db: crate::Db<'db>, exports: Option<P<'db, SymbolTable<'db>>>) {
        if exports.is_some() || self.tables().is_some() {
            self.tables_for_write(db).exports.set(exports);
        }
    }
    #[inline]
    pub fn parent(&self) -> Option<P<'db, Symbol<'db>>> {
        match self.data().target.get() {
            Target::Direct(parent) => parent,
            Target::Indirect(tables) => tables.parent.get(),
        }
    }
    #[inline]
    pub fn set_parent(&self, parent: Option<P<'db, Symbol<'db>>>) {
        let target = &self.data().target;
        match target.get() {
            Target::Direct(_) => target.set(Target::Direct(parent)),
            Target::Indirect(tables) => tables.parent.set(parent),
        }
    }
    #[inline]
    pub fn export_symbol(&self) -> Option<P<'db, Symbol<'db>>> {
        self.tables()?.export_symbol.get()
    }
    #[inline]
    pub fn set_export_symbol(
        &self,
        db: crate::Db<'db>,
        export_symbol: Option<P<'db, Symbol<'db>>>,
    ) {
        if export_symbol.is_some() || self.tables().is_some() {
            self.tables_for_write(db).export_symbol.set(export_symbol);
        }
    }

    pub fn is_external_module(&self) -> bool {
        self.flags.get().intersects(SymbolFlags::Module)
            && is_ambient_module_symbol_name(self.name())
    }

    // See comment on `declareModuleMember` in `binder.go`.
    pub fn combined_local_and_export_symbol_flags(&self) -> SymbolFlags {
        if let Some(export_symbol) = self.export_symbol() {
            return self.flags.get() | export_symbol.flags.get();
        }
        self.flags.get()
    }
}

// GetSourceFileOfSymbol returns the owning file of a published binder symbol, or
// nil for a non-file-owned symbol, even if it borrows declarations from a file.
// Ownership recovery walks only the first declaration's AST parents.
pub fn get_source_file_of_symbol<'db>(
    symbol: P<'db, Symbol<'db>>,
) -> Option<P<'db, SourceFile<'db>>> {
    let mut symbol = symbol;
    if symbol.flags.get().intersects(SymbolFlags::Transient) {
        return None;
    }
    if symbol.declarations().is_empty() {
        // A class's implicit prototype has no declaration of its own.
        assert!(
            symbol.flags.get().intersects(SymbolFlags::Prototype),
            "File-bound symbol has no declarations"
        );
        let parent = symbol.parent();
        assert!(
            parent.is_some_and(|p| p.flags.get().intersects(SymbolFlags::Class)),
            "Prototype has no declaring class"
        );
        symbol = parent.unwrap();
        assert!(
            !symbol.flags.get().intersects(SymbolFlags::Transient),
            "Prototype parent is not file-bound"
        );
        assert!(!symbol.declarations().is_empty(), "Prototype parent has no declarations");
    }
    let first = symbol.declarations()[0];
    let file = get_source_file_of_node(first);
    assert!(file.is_some(), "File-bound declaration has no source file");
    file
}

// SymbolTable
//
// Go's `SymbolTable` is a `*SymbolMap` that iterates in insertion order. Here it is an arena object handled as
// `P<SymbolTable>`; a Go nil table is `None`. Iteration is in insertion order and returns snapshots.
//
// Store the first two entries inline. Linear tables own a short buffer. Above
// the linear limit a boxed vector and hash index preserve insertion order.
// Replacing a name keeps its position. Deletion shifts later entries down.
//
// Entries cache a fingerprint and a typed symbol handle. A proxy represents a key
// that differs from the symbol's name. Each lookup checks the full text on a hit.
#[derive(Default)]
pub struct SymbolTable<'db>(FrozenCell<SymbolMap<'db>>);

const SYMBOL_TABLE_LINEAR_MAX: usize = 16;

// Keep the filter at the same offset for every variant. For the two inline entries,
// store just the high byte of the metadata (proxy and seven fingerprint bits).
// On promotion recover the entire fingerprint from the key. Fixed-size linear
// buffers have thin box pointers and use the same full entries as the index.
#[repr(u8)]
enum SymbolMap<'db> {
    Empty { reserve: u8, filter: u32 },
    Inline { len: u8, tags: [u8; 2], filter: u32, stored: [P<'db, Symbol<'db>>; 2] },
    Four { len: u8, filter: u32, entries: Box<[SymbolMapEntry<'db>; 4]> },
    Eight { len: u8, filter: u32, entries: Box<[SymbolMapEntry<'db>; 8]> },
    Sixteen { len: u8, filter: u32, entries: Box<[SymbolMapEntry<'db>; 16]> },
    Indexed { filter: u32, map: Box<IndexedMap<'db>> },
}

#[derive(Clone)]
struct IndexedMap<'db> {
    entries: Vec<SymbolMapEntry<'db>>,
    index: HashTable<u32>,
}

impl Clone for SymbolMap<'_> {
    fn clone(&self) -> Self {
        // The checker refills a scratch table for every member layout. Its
        // high-water mark can be hundreds of times the size of a snapshot.
        if let Self::Inline { len, tags, filter, stored } = *self {
            return Self::Inline { len, tags, filter, stored };
        }
        let entries = self.full_entries();
        let filter = self.filter();
        match entries {
            [] => Self::default(),
            [one] => Self::inline(*one, *one, 1, filter),
            [a, b] => Self::inline(*a, *b, 2, filter),
            _ if entries.len() <= SYMBOL_TABLE_LINEAR_MAX => {
                Self::linear(entries, entries.len(), filter)
            }
            _ => {
                let Self::Indexed { map, .. } = self else { unreachable!() };
                if map.index.capacity() < entries.len() * 2 {
                    return Self::Indexed { filter, map: map.clone() };
                }
                let index = Self::make_index(entries, entries.len());
                Self::Indexed {
                    filter,
                    map: Box::new(IndexedMap { entries: entries.into(), index }),
                }
            }
        }
    }
}

impl Default for SymbolMap<'_> {
    fn default() -> Self {
        Self::Empty { reserve: 0, filter: 0 }
    }
}

const _: () = {
    const COMPACT: bool = usize::BITS == 32;
    assert!(size_of::<SymbolMap>() == if COMPACT { 16 } else { 24 });
    assert!(size_of::<SymbolTable>() == size_of::<SymbolMap>() + size_of::<usize>());
};

/// A proxy is also a symbol with an immutable name. Only a 32-bit host
/// needs a separate fingerprint in the table.
#[derive(Clone, Copy)]
struct SymbolMapEntry<'db> {
    stored: P<'db, Symbol<'db>>,
    #[cfg(target_pointer_width = "32")]
    metadata: u32,
}

const _: () = assert!(size_of::<SymbolMapEntry>() == 8);

#[derive(Clone, Copy, PartialEq, Eq)]
struct KeyPrint(u32);

impl KeyPrint {
    #[inline]
    fn of(hash: u32) -> KeyPrint {
        KeyPrint(hash & !SymbolMapEntry::PROXY)
    }

    /// The key's top `HASH_BITS` hash bits.
    #[inline]
    fn hash(self) -> usize {
        (self.0 >> (SymbolMapEntry::HASH_SHIFT - SymbolMapEntry::LEN_SHIFT)) as usize
    }
}

impl<'db> SymbolMapEntry<'db> {
    const PROXY: u32 = 1 << 31;

    #[inline]
    fn new(
        db: crate::Db<'db>,
        key: &'db str,
        symbol: P<'db, Symbol<'db>>,
        print: KeyPrint,
    ) -> SymbolMapEntry<'db> {
        if same_text(symbol.name(), key) {
            Self::from_parts(symbol, print.0)
        } else {
            Self::from_parts(Symbol::new_name_proxy(db, key, symbol), print.0 | Self::PROXY)
        }
    }

    #[inline]
    fn from_parts(stored: P<'db, Symbol<'db>>, metadata: u32) -> Self {
        #[cfg(target_pointer_width = "64")]
        debug_assert_eq!(stored.origin.key, metadata);
        Self {
            stored,
            #[cfg(target_pointer_width = "32")]
            metadata,
        }
    }

    #[inline]
    fn metadata(self) -> u32 {
        #[cfg(target_pointer_width = "64")]
        {
            self.stored.origin.key
        }
        #[cfg(target_pointer_width = "32")]
        {
            self.metadata
        }
    }

    #[cold]
    fn proxy_target(proxy: P<'db, Symbol<'db>>) -> P<'db, Symbol<'db>> {
        proxy.parent().expect("name proxy has a target")
    }

    #[inline]
    fn handle(self) -> EntryHandle<'db> {
        EntryHandle { stored: self.stored, tag: (self.metadata() >> 24) as u8 }
    }

    #[inline]
    fn key(self) -> &'db str {
        let stored = self.stored;
        stored.name()
    }

    #[inline]
    fn set_symbol(&mut self, db: crate::Db<'db>, key: &'db str, symbol: P<'db, Symbol<'db>>) {
        *self = Self::new(db, key, symbol, self.print());
    }

    #[inline]
    fn print(self) -> KeyPrint {
        KeyPrint(self.metadata() & !Self::PROXY)
    }
}

/// The common part of inline and full entries. The filter uses different bits
/// from this tag, so most misses can skip both name reads.
#[derive(Clone, Copy)]
struct EntryHandle<'db> {
    stored: P<'db, Symbol<'db>>,
    tag: u8,
}

impl<'db> EntryHandle<'db> {
    const PROXY: u8 = (SymbolMapEntry::PROXY >> 24) as u8;

    #[inline]
    fn key(self) -> &'db str {
        self.stored.name()
    }

    #[inline]
    fn symbol(self) -> P<'db, Symbol<'db>> {
        if self.tag & Self::PROXY != 0 {
            return SymbolMapEntry::proxy_target(self.stored);
        }
        self.stored
    }

    fn full(self) -> SymbolMapEntry<'db> {
        #[cfg(target_pointer_width = "64")]
        {
            SymbolMapEntry { stored: self.stored }
        }
        #[cfg(target_pointer_width = "32")]
        {
            let print = KeyPrint::of(hash_name(self.key()));
            let proxy = ((self.tag as u32) << 24) & SymbolMapEntry::PROXY;
            SymbolMapEntry::from_parts(self.stored, print.0 | proxy)
        }
    }
}

/// A successful search only needs the proxy bit of the fingerprint.
/// Every index into a non-zero-sized entry slice fits in `isize::MAX`.
/// Keeping that bit with the index lets search return two scalars, while
/// the symbol stays a typed handle in both pointer representations.
#[derive(Clone, Copy)]
struct FoundEntry<'db> {
    stored: P<'db, Symbol<'db>>,
    position: usize,
}

impl<'db> FoundEntry<'db> {
    const PROXY: usize = 1 << (usize::BITS - 1);

    #[inline]
    fn new(index: usize, entry: EntryHandle<'db>) -> Self {
        debug_assert!(isize::try_from(index).is_ok());
        let proxy = usize::from(entry.tag & EntryHandle::PROXY) << (usize::BITS - 8);
        Self { stored: entry.stored, position: index | proxy }
    }

    #[inline]
    fn index(self) -> usize {
        self.position & !Self::PROXY
    }

    #[inline]
    fn symbol(self) -> P<'db, Symbol<'db>> {
        if self.position & Self::PROXY != 0 {
            return SymbolMapEntry::proxy_target(self.stored);
        }
        self.stored
    }
}

/// A symbol name's 32-bit hash: one widening multiply over the first and last bytes (names of up to 16 bytes, nearly
/// all of them), the string hasher beyond that. Every lookup hashes its name, so this is kept to a few instructions.
///
/// Every bit range has to be well spread: a table's filter reads the low bits, an entry's fingerprint and the home slot
/// of `PositionIndex` the top ones. A name of fewer than 8 bytes has too few varying bits to be both factors of the
/// product ("0", "1", ... of a tuple's members got the same top bits), so it is multiplied by a constant instead.
#[inline]
fn hash_name(name: &str) -> u32 {
    const SHORT_FACTOR: u64 = 0x9E37_79B9_7F4A_7C15;
    let b = name.as_bytes();
    let len = b.len();
    let (x, y) = if len >= 8 {
        if len > 16 {
            let h = FxBuildHasher.hash_one(name);
            return (h ^ (h >> 32)) as u32;
        }
        (
            u64::from_le_bytes(b[..8].try_into().unwrap()),
            u64::from_le_bytes(b[len - 8..].try_into().unwrap()),
        )
    } else if len >= 4 {
        let first = u32::from_le_bytes(b[..4].try_into().unwrap()) as u64;
        let last = u32::from_le_bytes(b[len - 4..].try_into().unwrap()) as u64;
        // Not 32: the two halves of a four-byte name would be equal, which the folding below cancels out.
        (first | (last << 28), SHORT_FACTOR)
    } else if len > 0 {
        let bytes = b[0] as u64 | ((b[len / 2] as u64) << 8) | ((b[len - 1] as u64) << 16);
        (bytes, SHORT_FACTOR)
    } else {
        (0, 0)
    };
    // The two constants are AArch64 logical immediates (one `eor` each, no four-instruction load).
    let m = ((x ^ 0x5555_5555_5555_5555) as u128)
        .wrapping_mul((y ^ 0x3333_3333_3333_3333 ^ len as u64) as u128);
    let h = (m as u64) ^ ((m >> 64) as u64);
    (h ^ (h >> 32)) as u32
}

/// `a == b`, decided without reading the bytes when both are the same string: over 40% of lookup hits use the very
/// string the symbol was named with (an instantiated property looked up by its declaration's name), and an insert
/// nearly always stores a symbol under its own name.
#[inline]
fn same_text(a: &str, b: &str) -> bool {
    a.len() == b.len() && (std::ptr::eq(a.as_ptr(), b.as_ptr()) || a.as_bytes() == b.as_bytes())
}

/// `a == b` for two strings of the same length of at most 16 bytes, with the loads `hash_name` makes (no call).
#[inline]
fn short_text_eq(a: &[u8], b: &[u8]) -> bool {
    let len = a.len();
    debug_assert!(len == b.len() && len <= 16);
    if len >= 8 {
        a.first_chunk::<8>() == b.first_chunk::<8>() && a.last_chunk::<8>() == b.last_chunk::<8>()
    } else if len >= 4 {
        a.first_chunk::<4>() == b.first_chunk::<4>() && a.last_chunk::<4>() == b.last_chunk::<4>()
    } else {
        len == 0 || a[0] == b[0] && a[len / 2] == b[len / 2] && a[len - 1] == b[len - 1]
    }
}

/// Hashbrown selects the bucket from the low bits and its tag from bits 13..20.
#[inline]
fn index_hash(hash: u32) -> u64 {
    let h = KeyPrint::of(hash).0 as u64;
    h | (h << 44)
}

impl<'db> SymbolMap<'db> {
    fn with_capacity(n: usize) -> SymbolMap<'db> {
        if n <= SYMBOL_TABLE_LINEAR_MAX {
            // Reserve on the first insertion, when we have a valid handle for each slot.
            Self::Empty { reserve: n as u8, filter: 0 }
        } else {
            Self::Indexed {
                filter: 0,
                map: Box::new(IndexedMap {
                    entries: Vec::with_capacity(n),
                    index: HashTable::with_capacity(n),
                }),
            }
        }
    }

    fn inline(a: SymbolMapEntry<'db>, b: SymbolMapEntry<'db>, len: u8, filter: u32) -> Self {
        Self::Inline {
            len,
            tags: [a.handle().tag, b.handle().tag],
            filter,
            stored: [a.stored, b.stored],
        }
    }

    fn linear(old: &[SymbolMapEntry<'db>], capacity: usize, filter: u32) -> Self {
        fn copy<'db, const N: usize>(old: &[SymbolMapEntry<'db>]) -> Box<[SymbolMapEntry<'db>; N]> {
            let mut entries = Box::new([old[0]; N]);
            entries[..old.len()].copy_from_slice(old);
            entries
        }
        let len = old.len() as u8;
        match capacity {
            0..=4 => Self::Four { len, filter, entries: copy(old) },
            5..=8 => Self::Eight { len, filter, entries: copy(old) },
            9..=16 => Self::Sixteen { len, filter, entries: copy(old) },
            _ => unreachable!(),
        }
    }

    #[inline]
    fn len(&self) -> usize {
        match self {
            Self::Empty { .. } => 0,
            Self::Inline { len, .. }
            | Self::Four { len, .. }
            | Self::Eight { len, .. }
            | Self::Sixteen { len, .. } => *len as usize,
            Self::Indexed { map, .. } => map.entries.len(),
        }
    }

    #[inline]
    fn entry(&self, i: usize) -> EntryHandle<'db> {
        match self {
            Self::Inline { len, tags, stored, .. } => {
                assert!(i < *len as usize);
                EntryHandle { stored: stored[i], tag: tags[i] }
            }
            _ => self.full_entries()[i].handle(),
        }
    }

    /// Entries of tables with full fingerprints. Inline tables use `entry` for
    /// reads and `with_full_entries` for promotion or a combined name filter.
    #[inline]
    fn full_entries(&self) -> &[SymbolMapEntry<'db>] {
        match self {
            Self::Empty { .. } => &[],
            Self::Inline { .. } => unreachable!(),
            Self::Four { len, entries, .. } => &entries[..*len as usize],
            Self::Eight { len, entries, .. } => &entries[..*len as usize],
            Self::Sixteen { len, entries, .. } => &entries[..*len as usize],
            Self::Indexed { map, .. } => &map.entries,
        }
    }

    fn with_full_entries<R>(&self, f: impl FnOnce(&[SymbolMapEntry<'db>]) -> R) -> R {
        match self {
            Self::Inline { len: 0, .. } => f(&[]),
            Self::Inline { len: 1, .. } => f(&[self.entry(0).full()]),
            Self::Inline { .. } => f(&[self.entry(0).full(), self.entry(1).full()]),
            _ => f(self.full_entries()),
        }
    }

    #[inline]
    fn linear_buffer(&mut self) -> (&mut u8, &mut u32, &mut [SymbolMapEntry<'db>]) {
        match self {
            Self::Four { len, filter, entries } => (len, filter, &mut entries[..]),
            Self::Eight { len, filter, entries } => (len, filter, &mut entries[..]),
            Self::Sixteen { len, filter, entries } => (len, filter, &mut entries[..]),
            _ => unreachable!(),
        }
    }

    #[inline]
    fn index(&self) -> Option<&HashTable<u32>> {
        match self {
            Self::Indexed { map, .. } => Some(&map.index),
            _ => None,
        }
    }

    // Putting the filter at the same offset in each variant keeps misses on
    // the table's cache line. Deletes leave a superset until the next clear.
    #[inline]
    fn bits(hash: u32) -> u32 {
        (1 << (hash & 31)) | (1 << ((hash >> 6) & 31))
    }

    #[inline]
    fn filter(&self) -> u32 {
        match self {
            Self::Empty { filter, .. }
            | Self::Inline { filter, .. }
            | Self::Four { filter, .. }
            | Self::Eight { filter, .. }
            | Self::Sixteen { filter, .. }
            | Self::Indexed { filter, .. } => *filter,
        }
    }

    #[inline]
    fn filter_mut(&mut self) -> &mut u32 {
        match self {
            Self::Empty { filter, .. }
            | Self::Inline { filter, .. }
            | Self::Four { filter, .. }
            | Self::Eight { filter, .. }
            | Self::Sixteen { filter, .. }
            | Self::Indexed { filter, .. } => filter,
        }
    }

    #[inline]
    fn find(&self, name: &str, hash: u32) -> Option<FoundEntry<'db>> {
        let bits = Self::bits(hash);
        if self.filter() & bits != bits {
            return None;
        }
        self.search(name, hash)
    }

    #[inline]
    fn insert(
        &mut self,
        db: crate::Db<'db>,
        key: HashedName<'db>,
        symbol: P<'db, Symbol<'db>>,
        replace: bool,
    ) -> Result<usize, (usize, P<'db, Symbol<'db>>)> {
        let HashedName { name, hash } = key;
        if let Some(entry) = self.find(name, hash) {
            let i = entry.index();
            if !replace {
                return Err((i, entry.symbol()));
            }
            match self {
                Self::Inline { tags, stored, .. } => {
                    let e = SymbolMapEntry::new(db, name, symbol, KeyPrint::of(hash));
                    tags[i] = e.handle().tag;
                    stored[i] = e.stored;
                }
                Self::Indexed { map, .. } => map.entries[i].set_symbol(db, name, symbol),
                _ => self.linear_buffer().2[i].set_symbol(db, name, symbol),
            }
            return Ok(i);
        }
        let entry = SymbolMapEntry::new(db, name, symbol, KeyPrint::of(hash));
        Ok(self.push(entry, hash))
    }

    // The caller already knows which buffer is live. Only the occupied
    // prefix can match, including after a deletion or a refill.
    #[inline]
    fn search_linear(
        entries: &[SymbolMapEntry<'db>],
        len: u8,
        print: KeyPrint,
    ) -> Option<(usize, EntryHandle<'db>)> {
        let (i, entry) =
            entries[..len as usize].iter().enumerate().find(|(_, e)| e.print() == print)?;
        Some((i, entry.handle()))
    }

    /// After the filter, look up the first matching fingerprint. Return
    /// its position and handle together. Short names usually match this
    /// first candidate. Keep long names and collisions off that path.
    #[inline(never)]
    fn search(&self, name: &str, hash: u32) -> Option<FoundEntry<'db>> {
        let print = KeyPrint::of(hash);
        let (i, entry) = match self {
            Self::Empty { .. } => return None,
            Self::Inline { len, tags, stored, .. } => {
                let tag = (print.0 >> 24) as u8;
                let i = if *len > 0 && tags[0] & !EntryHandle::PROXY == tag {
                    0
                } else if *len == 2 && tags[1] & !EntryHandle::PROXY == tag {
                    1
                } else {
                    return None;
                };
                (i, EntryHandle { stored: stored[i], tag: tags[i] })
            }
            Self::Four { len, entries, .. } => {
                Self::search_linear(entries.as_slice(), *len, print)?
            }
            Self::Eight { len, entries, .. } => {
                Self::search_linear(entries.as_slice(), *len, print)?
            }
            Self::Sixteen { len, entries, .. } => {
                Self::search_linear(entries.as_slice(), *len, print)?
            }
            Self::Indexed { map, .. } => {
                let i = *map
                    .index
                    .find(index_hash(hash), |&i| map.entries[i as usize].print() == print)?
                    as usize;
                (i, map.entries[i].handle())
            }
        };
        let key = entry.key();
        let candidate = FoundEntry::new(i, entry);
        if key.len() == name.len() {
            if std::ptr::eq(key.as_ptr(), name.as_ptr()) {
                return Some(candidate);
            }
            if name.len() > 16 {
                return self.search_long(candidate, key, name, hash);
            }
            if short_text_eq(key.as_bytes(), name.as_bytes()) {
                return Some(candidate);
            }
        }
        self.search_collision(name, hash, i)
    }

    // A long key can still match the first candidate. Reuse its name and
    // handle without touching the table again unless the bytes differ.
    #[inline(never)]
    fn search_long(
        &self,
        candidate: FoundEntry<'db>,
        key: &str,
        name: &str,
        hash: u32,
    ) -> Option<FoundEntry<'db>> {
        if key.as_bytes() == name.as_bytes() {
            Some(candidate)
        } else {
            self.search_collision(name, hash, candidate.index())
        }
    }

    /// The first fingerprint matched but its key differed.
    #[cold]
    fn search_collision(&self, name: &str, hash: u32, i: usize) -> Option<FoundEntry<'db>> {
        if let Self::Inline { len, .. } = self {
            // Both entries may have the same seven-bit fingerprint.
            let at = (i + 1..*len as usize).find(|&j| same_text(self.entry(j).key(), name))?;
            return Some(FoundEntry::new(at, self.entry(at)));
        }
        let print = KeyPrint::of(hash);
        let entries = self.full_entries();
        let matches =
            |j: usize| j != i && entries[j].print() == print && same_text(entries[j].key(), name);
        let at = match self.index() {
            None => (i + 1..entries.len()).find(|&j| matches(j)),
            Some(index) => {
                index.find(index_hash(hash), |&j| matches(j as usize)).map(|&j| j as usize)
            }
        }?;
        Some(FoundEntry::new(at, entries[at].handle()))
    }

    fn reserve(&mut self, additional: usize) {
        if additional == 0 {
            return;
        }
        if let Self::Indexed { map, .. } = self {
            map.entries.reserve(additional);
            let entries = &map.entries;
            map.index.reserve(additional, |&i| index_hash(entries[i as usize].print().0));
            return;
        }
        let needed = self.len().saturating_add(additional);
        if needed > SYMBOL_TABLE_LINEAR_MAX {
            self.build_index(needed);
        } else if let Self::Empty { reserve, .. } = self {
            *reserve = (*reserve).max(needed as u8);
        } else {
            let capacity = match self {
                Self::Inline { .. } => 2,
                _ => self.linear_buffer().2.len(),
            };
            if needed > capacity {
                self.grow_linear((2 * capacity).max(needed).min(SYMBOL_TABLE_LINEAR_MAX));
            }
        }
    }

    fn grow_linear(&mut self, capacity: usize) {
        *self = self.with_full_entries(|old| {
            if old.is_empty() {
                Self::with_capacity(capacity)
            } else {
                Self::linear(old, capacity, self.filter())
            }
        });
    }

    fn push(&mut self, entry: SymbolMapEntry<'db>, hash: u32) -> usize {
        let bits = Self::bits(hash);
        // Only growth can change the representation. In the common case read the
        // length, publish the entry and update the filter in a single match.
        loop {
            match self {
                Self::Empty { reserve, .. } => {
                    *self = if *reserve > 2 {
                        Self::linear(&[entry], *reserve as usize, bits)
                    } else {
                        Self::inline(entry, entry, 1, bits)
                    };
                    return 0;
                }
                Self::Inline { len, filter, tags, stored } => {
                    let i = *len as usize;
                    if i < stored.len() {
                        tags[i] = entry.handle().tag;
                        stored[i] = entry.stored;
                        *len += 1;
                        *filter |= bits;
                        return i;
                    }
                    self.grow_linear(4);
                }
                Self::Four { .. } | Self::Eight { .. } | Self::Sixteen { .. } => {
                    let (len, filter, entries) = self.linear_buffer();
                    let i = *len as usize;
                    if i < entries.len() {
                        entries[i] = entry;
                        *len += 1;
                        *filter |= bits;
                        return i;
                    }
                    if i == SYMBOL_TABLE_LINEAR_MAX {
                        self.build_index(i + i / 2);
                    } else {
                        self.grow_linear(2 * i);
                    }
                }
                Self::Indexed { filter, map } => {
                    let entries = &mut map.entries;
                    let i = entries.len();
                    let position = u32::try_from(i).expect("symbol table position overflow");
                    if i == entries.capacity() && i >= 8 {
                        entries.reserve_exact(i / 2);
                    }
                    entries.push(entry);
                    map.index.insert_unique(index_hash(hash), position, |&j| {
                        index_hash(entries[j as usize].print().0)
                    });
                    *filter |= bits;
                    return i;
                }
            }
        }
    }

    /// Replaces the index with one of every entry that has room for `capacity` entries.
    #[cold]
    fn build_index(&mut self, capacity: usize) {
        let mut entries = Vec::with_capacity(capacity);
        self.with_full_entries(|old| entries.extend_from_slice(old));
        let index = Self::make_index(&entries, capacity);
        *self =
            Self::Indexed { filter: self.filter(), map: Box::new(IndexedMap { entries, index }) };
    }

    fn make_index(entries: &[SymbolMapEntry<'db>], capacity: usize) -> HashTable<u32> {
        let mut index = HashTable::with_capacity(capacity);
        for (i, entry) in entries.iter().enumerate() {
            index.insert_unique(index_hash(entry.print().0), i as u32, |&j| {
                index_hash(entries[j as usize].print().0)
            });
        }
        index
    }

    fn shift_remove(&mut self, name: &str) {
        let hash = hash_name(name);
        let Some(i) = self.search(name, hash).map(FoundEntry::index) else {
            return;
        };
        if let Self::Indexed { map, .. } = self {
            if let Ok(entry) = map.index.find_entry(index_hash(hash), |&j| j as usize == i) {
                entry.remove();
            }
            for j in &mut map.index {
                if *j as usize > i {
                    *j -= 1;
                }
            }
            map.entries.remove(i);
            return;
        }
        if let Self::Inline { len, stored, tags, .. } = self {
            stored.copy_within(i + 1..*len as usize, i);
            tags.copy_within(i + 1..*len as usize, i);
            *len -= 1;
        } else {
            let (len, _, entries) = self.linear_buffer();
            entries.copy_within(i + 1..*len as usize, i);
            *len -= 1;
        }
    }

    fn clear(&mut self) {
        *self.filter_mut() = 0;
        match self {
            Self::Empty { .. } => {}
            Self::Inline { len, .. }
            | Self::Four { len, .. }
            | Self::Eight { len, .. }
            | Self::Sixteen { len, .. } => *len = 0,
            Self::Indexed { map, .. } => {
                // The checker reuses a scratch table for layouts of very different
                // sizes. Avoid clearing a large old index on every small layout.
                if map.index.capacity() > 4 * map.entries.len().max(SYMBOL_TABLE_LINEAR_MAX) {
                    *self = Self::default();
                } else {
                    map.entries.clear();
                    map.index.clear();
                }
            }
        }
    }

    fn collect_entries<T>(&self, f: impl Fn(EntryHandle<'db>) -> T) -> Vec<T> {
        if let Self::Inline { .. } = self {
            (0..self.len()).map(|i| f(self.entry(i))).collect()
        } else {
            self.full_entries().iter().map(|e| f(e.handle())).collect()
        }
    }
}

/// A name with its hash, for looking one name up in several tables (a property lookup's own members, then
/// `Function`'s and `Object`'s) and testing it against a `NameFilter` without hashing it again for each.
#[derive(Clone, Copy)]
pub struct HashedName<'a> {
    name: &'a str,
    hash: u32,
}

impl<'a> HashedName<'a> {
    // A table uses the low 31 bits for both its index and its filter. These
    // keys stay inside the table so callers of hash() still see all 32 bits.
    #[inline]
    fn for_table(name: &'a str, symbol: P<'a, Symbol<'a>>) -> Self {
        #[cfg(target_pointer_width = "64")]
        if same_text(name, symbol.name()) {
            return Self { name, hash: symbol.origin.key };
        }
        #[cfg(target_pointer_width = "32")]
        let _ = symbol;
        Self::new(name)
    }

    #[inline]
    pub fn new(name: &'a str) -> HashedName<'a> {
        HashedName { name, hash: hash_name(name) }
    }

    #[inline]
    pub fn as_str(self) -> &'a str {
        self.name
    }

    /// The name's 32-bit hash (the one symbol tables use).
    #[inline]
    pub fn hash(&self) -> u32 {
        self.hash
    }

    /// The hash for a `HashTable` by name: hashbrown takes the bucket from the low bits and its 7-bit tag from the top
    /// ones, here name hash bits 13-19, which the bucket of a table below 8192 buckets does not use. One shifted `orr`,
    /// no constant to load.
    #[inline]
    pub fn index_hash(&self) -> u64 {
        let hash = self.hash as u64;
        hash | (hash << 44)
    }

    #[inline]
    pub fn name(&self) -> &'a str {
        self.name
    }
}

/// Rejects names absent from every table in a group.
///
/// A 256-bit Bloom filter of the keys of a few tables taken together (two bits per key, other hash bits than
/// a table's own filter), for a lookup that tries the same tables for every name: a name it rejects is a key
/// of none of them.
///
/// It holds the keys the tables had when they were added; the owner drops it when they may change.
#[derive(Clone, Copy, Default)]
pub struct NameFilter([u64; 4]);

impl NameFilter {
    #[inline]
    fn bit_positions(hash: u32) -> [u32; 2] {
        [(hash >> 12) & 255, (hash >> 20) & 255]
    }

    pub fn add_keys(&mut self, table: &SymbolTable<'_>) {
        self.add_map(&table.0.borrow());
    }

    pub fn add_layout_keys(&mut self, members: &LayoutMembers<'_>) {
        self.add_map(&members.0);
    }

    fn add_map(&mut self, m: &SymbolMap<'_>) {
        m.with_full_entries(|entries| {
            for entry in entries {
                for b in Self::bit_positions(entry.print().0) {
                    self.0[(b >> 6) as usize] |= 1 << (b & 63);
                }
            }
        });
    }

    #[inline]
    pub fn may_contain(&self, key: HashedName<'_>) -> bool {
        Self::bit_positions(key.hash)
            .iter()
            .all(|&b| self.0[(b >> 6) as usize] & (1 << (b & 63)) != 0)
    }
}

/// Members built by one checker before publishing a layout or mapped type.
///
/// Every key is its symbol's own name, so these entries never need proxies.
#[derive(Default, Clone)]
pub struct LayoutMembers<'db>(SymbolMap<'db>);

impl<'db> LayoutMembers<'db> {
    /// Return an existing member, or insert a new one with the given name.
    /// Exclusive access keeps the vacant slot valid across recursive checking.
    #[inline]
    pub fn insert_with(
        &mut self,
        name: &str,
        create: impl FnOnce() -> P<'db, Symbol<'db>>,
    ) -> Option<P<'db, Symbol<'db>>> {
        let hash = hash_name(name);
        if let Some(entry) = self.0.find(name, hash) {
            return Some(entry.stored);
        }
        let symbol = create();
        assert!(same_text(symbol.name(), name));
        self.0.push(SymbolMapEntry::from_parts(symbol, KeyPrint::of(hash).0), hash);
        None
    }

    /// Move a completed member map into a shared symbol table.
    pub fn into_table(self, db: crate::Db<'db>) -> P<'db, SymbolTable<'db>> {
        crate::store(db, SymbolTable(FrozenCell::new(self.0)))
    }

    /// Keep the first symbol at its insertion slot, including across base layouts.
    #[inline]
    pub fn insert(&mut self, symbol: P<'db, Symbol<'db>>) -> bool {
        let name = symbol.name();
        #[cfg(target_pointer_width = "64")]
        let hash = symbol.origin.key;
        #[cfg(target_pointer_width = "32")]
        let hash = hash_name(name);
        if self.0.find(name, hash).is_some() {
            return false;
        }
        let entry = SymbolMapEntry::from_parts(symbol, KeyPrint::of(hash).0);
        self.0.push(entry, hash);
        true
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }

    #[inline]
    pub fn index_of_hashed(&self, key: HashedName<'_>) -> Option<usize> {
        self.find_hashed(key).map(|(index, _)| index)
    }

    /// A layout contains direct entries. Keep the symbol from the search
    /// for a caller that needs to initialize the corresponding lazy slot.
    #[inline]
    pub fn find_hashed(&self, key: HashedName<'_>) -> Option<(usize, P<'db, Symbol<'db>>)> {
        self.0.find(key.name, key.hash).map(|entry| (entry.index(), entry.stored))
    }

    #[inline]
    pub fn symbol_at(&self, i: usize) -> P<'db, Symbol<'db>> {
        self.0.entry(i).stored
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn values(&self) -> Vec<P<'db, Symbol<'db>>> {
        self.0.collect_entries(|e| e.stored)
    }
}

impl<'db> SymbolTable<'db> {
    /// `lookup` of a name hashed beforehand.
    #[inline]
    pub fn lookup_hashed(&self, key: HashedName<'_>) -> Option<P<'db, Symbol<'db>>> {
        let m = self.0.borrow();
        m.find(key.name, key.hash).map(FoundEntry::symbol)
    }

    /// The position of `key`'s entry, the index `entry` takes (entries keep their insertion order).
    #[inline]
    pub fn index_of_hashed(&self, key: HashedName<'_>) -> Option<usize> {
        self.0.borrow().find(key.name, key.hash).map(FoundEntry::index)
    }

    /// Go `make(ast.SymbolTable)`.
    pub fn new(db: crate::Db<'db>) -> P<'db, SymbolTable<'db>> {
        crate::store(db, SymbolTable::default())
    }

    /// Go `make(ast.SymbolTable, n)`.
    pub fn with_capacity(db: crate::Db<'db>, n: usize) -> P<'db, SymbolTable<'db>> {
        crate::store(db, SymbolTable(FrozenCell::new(SymbolMap::with_capacity(n))))
    }

    /// Build a private table in insertion order, replacing duplicate keys as in `set`.
    pub fn from_entries(
        db: crate::Db<'db>,
        entries: impl ExactSizeIterator<Item = (&'db str, P<'db, Symbol<'db>>)>,
    ) -> P<'db, SymbolTable<'db>> {
        // Allocate first so name proxies use the table's region. No caller can
        // see this table while the iterator produces the entries.
        let table = Self::with_capacity(db, entries.len());
        {
            let mut map = table.get().0.borrow_mut();
            for (name, symbol) in entries {
                let _ = map.insert(db, HashedName::for_table(name, symbol), symbol, true);
            }
        }
        table
    }

    /// An inline table pre-sized for `n` entries (no arena allocation until promoted with `P::new`).
    pub fn with_capacity_value(n: usize) -> SymbolTable<'db> {
        SymbolTable(FrozenCell::new(SymbolMap::with_capacity(n)))
    }

    /// Ensures room for at least `additional` more entries without intermediate index rehashes.
    pub fn reserve(&self, additional: usize) {
        self.0.borrow_mut().reserve(additional);
    }

    /// Bind the first declaration of a name, or return the existing symbol for merging.
    /// The slot allocator runs under the table guard and must not reenter the table.
    #[inline]
    pub fn declare_if_absent(
        &self,
        writer: impl Into<crate::FileWriter<'db>>,
        name: &'db str,
        flags: SymbolFlags,
        parent: Option<P<'db, Symbol<'db>>>,
        allocate_slot: impl FnOnce() -> &'db P<'db, Node<'db>>,
    ) -> Result<P<'db, Symbol<'db>>, P<'db, Symbol<'db>>> {
        let mut map = self.0.borrow_mut();
        let hash = hash_name(name);
        if let Some(entry) = map.find(name, hash) {
            return Err(entry.symbol());
        }
        // The new symbol's own name is the key, so it never needs a proxy.
        let symbol = Symbol::declared(
            writer.into(),
            flags,
            HashedName { name, hash },
            parent,
            allocate_slot(),
        );
        map.push(SymbolMapEntry::from_parts(symbol, KeyPrint::of(hash).0), hash);
        Ok(symbol)
    }

    /// Inserts `symbol` under `name` if absent (returning its entry index), or returns the existing entry's
    /// index and symbol without modifying the table.
    #[inline]
    pub fn insert_if_absent(
        &self,
        db: crate::Db<'db>,
        name: &'db str,
        symbol: P<'db, Symbol<'db>>,
    ) -> Result<usize, (usize, P<'db, Symbol<'db>>)> {
        self.0.borrow_mut().insert(db, HashedName::for_table(name, symbol), symbol, false)
    }

    /// A copy of the table as a value (shared graph: a checker's copy of a frozen table held inline).
    #[must_use]
    pub fn clone_value(&self) -> SymbolTable<'db> {
        SymbolTable(FrozenCell::new(self.0.borrow().clone()))
    }

    /// Go `maps.Clone(table)` for a non-nil table.
    pub fn clone_table(&self, db: crate::Db<'db>) -> P<'db, SymbolTable<'db>> {
        crate::store(db, SymbolTable(FrozenCell::new(self.0.borrow().clone())))
    }

    /// Keep storage for refilling unless the index is much larger than the live set.
    pub fn clear(&self) {
        self.0.borrow_mut().clear();
    }

    /// Empties the table and frees its heap buffers (an arena table no one reads again: arena objects are never
    /// dropped, so its entry buffer and index would otherwise stay allocated).
    pub fn clear_and_free(&self) {
        drop(self.0.replace(SymbolMap::default()));
    }

    /// Go `table[name]`. On a `P<SymbolTable>` receiver `table.get(name)` resolves to `P::get`, so use
    /// `table.lookup(name)` (same thing) there.
    #[inline]
    pub fn get(&self, name: &str) -> Option<P<'db, Symbol<'db>>> {
        self.lookup(name)
    }

    #[inline]
    pub fn lookup(&self, name: &str) -> Option<P<'db, Symbol<'db>>> {
        let m = self.0.borrow();
        m.find(name, hash_name(name)).map(FoundEntry::symbol)
    }

    /// `lookup` that also returns the stored key.
    #[inline]
    pub fn lookup_entry(&self, name: &str) -> Option<(&'db str, P<'db, Symbol<'db>>)> {
        let m = self.0.borrow();
        m.find(name, hash_name(name)).map(|entry| (entry.stored.name(), entry.symbol()))
    }

    #[inline]
    pub fn set(&self, db: crate::Db<'db>, name: &'db str, symbol: P<'db, Symbol<'db>>) {
        let _ = self.0.borrow_mut().insert(db, HashedName::for_table(name, symbol), symbol, true);
    }

    /// Cache a property under a previously hashed lookup key. Recursive calls
    /// can populate the table, so check the current entries before inserting.
    #[inline]
    pub fn cache_property(
        &self,
        db: crate::Db<'db>,
        key: HashedName<'_>,
        symbol: P<'db, Symbol<'db>>,
    ) {
        let name = symbol.name();
        let name =
            if same_text(name, key.name) { name } else { tsrs_core::alloc_str(db, key.name) };
        let key = HashedName { name, hash: key.hash };
        let _ = self.0.borrow_mut().insert(db, key, symbol, true);
    }

    pub fn delete(&self, name: &str) {
        self.0.borrow_mut().shift_remove(name);
    }

    #[inline]
    pub fn has(&self, name: &str) -> bool {
        self.0.borrow().find(name, hash_name(name)).is_some()
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.0.borrow().len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.0.borrow().len() == 0
    }

    /// Iterates over a snapshot, so `f` may mutate the table.
    pub fn for_each(&self, mut f: impl FnMut(&'db str, P<'db, Symbol<'db>>)) {
        for (name, symbol) in self.entries() {
            f(name, symbol);
        }
    }

    pub fn entries(&self) -> Vec<(&'db str, P<'db, Symbol<'db>>)> {
        self.0.borrow().collect_entries(|e| (e.key(), e.symbol()))
    }

    /// Visit entries with one shared borrow. Drop the iterator before any
    /// callback that might mutate this table, including recursive resolution.
    #[inline]
    pub fn read_entries(
        &self,
    ) -> impl ExactSizeIterator<Item = (&'db str, P<'db, Symbol<'db>>)> + '_ {
        let map = self.0.borrow();
        (0..map.len()).map(move |i| {
            let entry = map.entry(i);
            (entry.key(), entry.symbol())
        })
    }

    /// The `i`-th entry in insertion order (`entries()[i]` without the snapshot). Iterating `0..len()` with the
    /// length read first visits what `entries()` would, as long as nothing is deleted meanwhile (a `set` replaces in
    /// place or appends past the end).
    #[inline]
    pub fn entry(&self, i: usize) -> (&'db str, P<'db, Symbol<'db>>) {
        let m = self.0.borrow();
        let entry = m.entry(i);
        (entry.key(), entry.symbol())
    }

    /// The key of the `i`-th entry in insertion order (`entry(i).0`), with its hash.
    #[inline]
    pub fn hashed_key_at(&self, i: usize) -> HashedName<'static> {
        HashedName::new(self.0.borrow().key(i))
    }

    /// Go `SymbolMap.SymbolAt`: the symbol of the `i`-th entry in insertion order (`entry(i).1`).
    #[inline]
    pub fn symbol_at(&self, i: usize) -> P<'db, Symbol<'db>> {
        self.0.borrow().entry(i).symbol()
    }

    pub fn keys(&self) -> Vec<&'db str> {
        let m = self.0.borrow();
        m.collect_entries(EntryHandle::key)
    }

    pub fn values(&self) -> Vec<P<'db, Symbol<'db>>> {
        self.0.borrow().collect_entries(EntryHandle::symbol)
    }
}

// Go uses the byte 0xFE, which is invalid UTF-8 and cannot live in a Rust `&str`. The port uses U+007F
// (DEL): a single byte, so `name.as_bytes()[0]` / `name.as_bytes()[1]` checks translate one to one, and it
// cannot occur in an IdentifierName. Translate Go `name[0] == '\xFE'` to
// `name.as_bytes().first() == Some(&InternalSymbolNamePrefixByte)`.
pub const INTERNAL_SYMBOL_NAME_PREFIX: &str = "\u{7f}";
pub const INTERNAL_SYMBOL_NAME_PREFIX_BYTE: u8 = 0x7f;

pub const INTERNAL_SYMBOL_NAME_CALL: &str = "\u{7f}call"; // Call signatures
pub const INTERNAL_SYMBOL_NAME_CONSTRUCTOR: &str = "\u{7f}constructor"; // Constructor implementations
pub const INTERNAL_SYMBOL_NAME_NEW: &str = "\u{7f}new"; // Constructor signatures
pub const INTERNAL_SYMBOL_NAME_INDEX: &str = "\u{7f}index"; // Index signatures
pub const INTERNAL_SYMBOL_NAME_EXPORT_STAR: &str = "\u{7f}export"; // Module export * declarations
pub const INTERNAL_SYMBOL_NAME_GLOBAL: &str = "\u{7f}global"; // Global self-reference
pub const INTERNAL_SYMBOL_NAME_MISSING: &str = "\u{7f}missing"; // Indicates missing symbol
pub const INTERNAL_SYMBOL_NAME_TYPE: &str = "\u{7f}type"; // Anonymous type literal symbol
pub const INTERNAL_SYMBOL_NAME_OBJECT: &str = "\u{7f}object"; // Anonymous object literal declaration
pub const INTERNAL_SYMBOL_NAME_JSX_ATTRIBUTES: &str = "\u{7f}jsxAttributes"; // Anonymous JSX attributes object literal declaration
pub const INTERNAL_SYMBOL_NAME_CLASS: &str = "\u{7f}class"; // Unnamed class expression
pub const INTERNAL_SYMBOL_NAME_FUNCTION: &str = "\u{7f}function"; // Unnamed function expression
pub const INTERNAL_SYMBOL_NAME_COMPUTED: &str = "\u{7f}computed"; // Computed property name declaration with dynamic name
pub const INTERNAL_SYMBOL_NAME_ASSIGNMENT_DECLARATION: &str = "\u{7f}assignment"; // Assignment declarations
pub const INTERNAL_SYMBOL_NAME_INSTANTIATION_EXPRESSION: &str = "\u{7f}instantiationExpression"; // Instantiation expressions
pub const INTERNAL_SYMBOL_NAME_IMPORT_ATTRIBUTES: &str = "\u{7f}importAttributes";
pub const INTERNAL_SYMBOL_NAME_EXPORT_EQUALS: &str = "export="; // Export assignment symbol
pub const INTERNAL_SYMBOL_NAME_DEFAULT: &str = "default"; // Default export symbol (technically not wholly internal, but included here for usability)
pub const INTERNAL_SYMBOL_NAME_THIS: &str = "this";
pub const INTERNAL_SYMBOL_NAME_MODULE_EXPORTS: &str = "module.exports";

pub fn symbol_name<'db>(symbol: P<'db, Symbol<'db>>) -> &'db str {
    let name = symbol.name();
    if name.as_bytes().first() == Some(&INTERNAL_SYMBOL_NAME_PREFIX_BYTE)
        && let Some(value_declaration) = symbol.value_declaration()
        && is_private_identifier_class_element_declaration(value_declaration)
    {
        return value_declaration.name().unwrap().text();
    }
    name
}

// EscapeAllInternalSymbolNames replaces internal symbol name markers with "__".
pub fn escape_all_internal_symbol_names(name: &str) -> String {
    name.replace(INTERNAL_SYMBOL_NAME_PREFIX, "__")
}

pub fn escape_internal_symbol_name(name: &str) -> String {
    if let Some(rest) = name.strip_prefix(INTERNAL_SYMBOL_NAME_PREFIX) {
        return format!("__{rest}");
    }
    name.to_string()
}

// EscapeSymbolName converts a binder symbol name into its escaped "__String"
// form. Internal names (prefixed with the sentinel) become "__"-prefixed,
// and user names that already begin with "__" gain an extra leading underscore
// so they can be distinguished from internal names.
pub fn escape_symbol_name(name: &str) -> String {
    if let Some(rest) = name.strip_prefix(INTERNAL_SYMBOL_NAME_PREFIX) {
        return format!("__{rest}");
    }
    let b = name.as_bytes();
    if b.len() >= 2 && b[0] == b'_' && b[1] == b'_' {
        return format!("_{name}");
    }
    name.to_string()
}
