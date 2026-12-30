// Port of types_test.go TestUnionIntersectionPropertyCacheSharing and TestUnionIntersectionPropertyCacheModes (upstream
// 3ed3a7d93): a complete property found by a non-augmented lookup also answers the augmented one, without a second
// table, while a partial one does not. Go builds a bare checker; here the checker belongs to a one-file program, and
// Go's runtime.GC() rounds have no counterpart.

use tsrs_ast::{CheckFlags, SymbolFlags, SymbolTable};
use tsrs_checker::types::ObjectFlags;
use tsrs_compiler::{Context, ProgramOptions, new_program};
use tsrs_core::alloc_str;

use crate::program_test::{config_for, host_for};

fn new_checker(db: tsrs_compiler::ProgramDb<'_>) -> Box<tsrs_checker::Checker<'_, '_>> {
    let files = [
        ("/src/tsconfig.json", r#"{"compilerOptions":{"noLib":true},"files":["a.ts"]}"#),
        ("/src/a.ts", "export {};"),
    ];
    let program = new_program(
        db,
        &Context::default(),
        ProgramOptions::new(config_for(db, &files), host_for(db, &files)),
    )
    .unwrap();
    tsrs_checker::new_checker(&db.checker, program)
}

#[test]
fn union_intersection_property_cache_sharing() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    for intersection in [false, true] {
        for augmented_first in [false, true] {
            let mut c = new_checker(db);
            let members = SymbolTable::new(db);
            for i in 0..300 {
                let name = alloc_str(db, &i.to_string());
                members.set(db, name, c.new_symbol(SymbolFlags::Property, name));
            }
            members.set(db, "", c.new_symbol(SymbolFlags::Property, ""));
            let object = c.new_anonymous_type(None, Some(members), &[], &[], &[]);
            let t = if intersection {
                c.new_intersection_type(ObjectFlags::None, &[object, object])
            } else {
                c.new_union_type(ObjectFlags::None, &[object, object])
            };
            let data = t.as_union_or_intersection_type();
            for name in members.keys() {
                let symbol = members.lookup(name).unwrap();
                assert_eq!(
                    c.get_union_or_intersection_property(t, name, !augmented_first),
                    Some(symbol)
                );
                assert_eq!(
                    c.get_union_or_intersection_property(t, name, augmented_first),
                    Some(symbol)
                );
            }
            let case = format!("intersection={intersection} augmented_first={augmented_first}");
            assert_eq!(data.property_cache(true).unwrap().len(), members.len(), "{case}");
            if !augmented_first {
                assert!(data.property_cache(false).is_none(), "{case}");
            }
            for name in members.keys() {
                let symbol = members.lookup(name).unwrap();
                assert_eq!(c.get_union_or_intersection_property(t, name, true), Some(symbol));
                assert_eq!(c.get_union_or_intersection_property(t, name, false), Some(symbol));
            }
        }
    }
}

#[test]
fn union_intersection_property_cache_modes() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    for intersection in [false, true] {
        let mut c = new_checker(db);
        let t = if intersection {
            c.new_intersection_type(ObjectFlags::None, &[])
        } else {
            c.new_union_type(ObjectFlags::None, &[])
        };
        let data = t.as_union_or_intersection_type();
        assert!(c.get_union_or_intersection_property(t, "missing", true).is_none());
        assert!(c.get_union_or_intersection_property(t, "missing", false).is_none());
        assert!(data.property_cache(false).is_none(), "intersection={intersection}");
        assert!(data.property_cache(true).is_none(), "intersection={intersection}");
        let without_augment = data.property_cache_for_write(&db.checker, true);
        let with_augment = data.property_cache_for_write(&db.checker, false);
        for flags in [CheckFlags::ReadPartial, CheckFlags::WritePartial] {
            let name = alloc_str(db, &flags.bits().to_string());
            let partial = c.new_symbol_ex(SymbolFlags::Property, name, flags);
            let complete = c.new_symbol(SymbolFlags::Property, name);
            without_augment.set(db, name, partial);
            assert_eq!(c.get_union_or_intersection_property(t, name, true), Some(partial));
            assert!(c.get_union_or_intersection_property(t, name, false).is_none());
            assert_eq!(
                c.get_property_of_union_or_intersection_type(t, name, true).is_none(),
                flags.intersects(CheckFlags::ReadPartial)
            );
            with_augment.set(db, name, complete);
            assert_eq!(c.get_union_or_intersection_property(t, name, false), Some(complete));
        }
        let non_augmented = c.new_symbol(SymbolFlags::Property, "different");
        let augmented = c.new_symbol(SymbolFlags::Property, "different");
        without_augment.set(db, "different", non_augmented);
        with_augment.set(db, "different", augmented);
        assert_eq!(c.get_union_or_intersection_property(t, "different", true), Some(non_augmented));
        assert_eq!(c.get_union_or_intersection_property(t, "different", false), Some(augmented));
    }
}
