use tsrs_ast::{Kind, SourceFileParseOptions};
use tsrs_core::{ScriptKind, arena::Region};

// Registered regions enable process-wide owner routing. Run each case in a fresh process.
fn in_child(test: &str) -> bool {
    if std::env::var_os("TSRS_ISOLATED_TEST").is_some_and(|name| name == test) {
        return true;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture", "--test-threads=1"])
        .env("TSRS_ISOLATED_TEST", test)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{stdout}{}", String::from_utf8_lossy(&output.stderr));
    assert!(stdout.contains("1 passed;"), "isolated case did not run: {stdout}");
    false
}

#[test]
fn source_descriptor_follows_the_file_outside_the_scratch_tree() {
    if !in_child("jsdoc_regions::source_descriptor_follows_the_file_outside_the_scratch_tree") {
        return;
    }
    let owner = Region::new(4096);
    let _scope = owner.enter();
    let options =
        || SourceFileParseOptions { file_name: "/a.ts".to_string(), ..Default::default() };
    let source = "const café = 1;";
    let file = {
        let scratch = Region::new_scratch(4096);
        let _tree = scratch.enter_scratch();
        tsrs_parser::parse_source_file(options(), source, ScriptKind::TS)
    };
    // Only the SourceFile and its text survive. Read no nodes from the old tree.
    assert!(Region::containing(file.addr()).unwrap().ptr_eq(&owner));
    assert!(Region::containing(file.text().as_ptr().addr()).unwrap().ptr_eq(&owner));
    let name = &file.text()[6..11];
    let token = tsrs_ast::NodeFactory::default().new_source_identifier(
        name,
        file.identifier_source.get(),
        tsrs_core::TextRange::new(5, 11),
    );
    assert!(std::ptr::eq(token.as_identifier().text(), name));
    assert_eq!(token.as_identifier().text(), "café");

    let embedded = tsrs_parser::parse_source_file_embedded(options(), source, ScriptKind::TS);
    assert!(std::ptr::eq(embedded.text(), source));
}

#[test]
fn lazy_jsdoc_survives_parser_reuse_and_request_region_release() {
    if !in_child("jsdoc_regions::lazy_jsdoc_survives_parser_reuse_and_request_region_release") {
        return;
    }

    let owner = Region::new(4096);
    let file = {
        let _scope = owner.enter();
        tsrs_parser::parse_source_file(
            SourceFileParseOptions { file_name: "/a.ts".to_string(), ..Default::default() },
            "/** @param {number} value */\nfunction a(value: number) {}\n\
             /** @param {string} text */\nfunction b(text: string) {}\nfunction empty() {}",
            ScriptKind::TS,
        )
    };
    let statements = file.statements().nodes();
    let first = {
        let request = Region::new(4096);
        let _scope = request.enter();
        let docs = statements[0].jsdoc(Some(file.get()));
        assert_eq!(docs.len(), 1);
        assert!(Region::containing(docs.as_ptr().addr()).unwrap().ptr_eq(&owner));
        docs
    };
    {
        let request = Region::new(4096);
        let _scope = request.enter();
        let second = statements[1].jsdoc(Some(file.get()));
        assert_eq!(second.len(), 1);
        assert!(Region::containing(second.as_ptr().addr()).unwrap().ptr_eq(&owner));
        assert_ne!(first[0], second[0]);
        assert_eq!(second[0].parent(), Some(statements[1]));
        assert_eq!(statements[2].jsdoc(Some(file.get())), []);
    }
    assert_eq!(first[0].parent(), Some(statements[0]));
    assert_eq!(first[0].as_jsdoc().tags().unwrap().nodes()[0].kind(), Kind::JSDocParameterTag);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                let cached = statements[0].jsdoc(Some(file.get()));
                assert!(std::ptr::eq(first, cached));
            });
        }
    });
}
