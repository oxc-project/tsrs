// The checker query requests microsoft/TypeScript#65589 adds (getRootSymbols, getTypeArgumentsForResolvedSignature,
// getTypeOfAssignmentPattern, getSymbolsOfParameterPropertyDeclaration, isValidPropertyAccess, isOptionalParameter)
// through a real session, with the expectations of upstream's API tests for them
// (packages/typescript/test/sync/api.test.ts). Nodes are named by request handles, as the client names them.

use std::sync::Arc;

use tsrs_api::{Handler, Response, Session, SessionOptions};
use tsrs_ast::{Kind, Node, SourceFile, get_node_id};
use tsrs_core::P;
use tsrs_core::json::{self, Value};
use tsrs_vfs::{FS, bundled, vfstest};

use crate::common::{get, num_of, str_of};

struct Api<'db> {
    session: Arc<Session<'db>>,
    snapshot: u64,
    projects: Vec<u64>,
}

impl<'db> Api<'db> {
    /// upstream `spawnAPI(files)` and a snapshot opening `configs`.
    fn new(
        db: tsrs_compiler::ProgramDb<'db>,
        files: &[(&str, &str)],
        configs: &[&str],
    ) -> Api<'db> {
        let fs: Arc<dyn FS> = Arc::new(bundled::wrap_fs(vfstest::from_map(
            files.iter().map(|(k, v)| (k.to_string(), v.to_string())),
            false,
        )));
        let session =
            Session::new(db, SessionOptions::new("/".to_string(), bundled::lib_path(), fs, false));
        let mut api = Api { session, snapshot: 0, projects: Vec::new() };
        let open = json::marshal(&Value::Array(
            configs.iter().map(|c| Value::String(c.to_string())).collect(),
        ))
        .unwrap();
        let r = api.json("createSnapshot", &format!(r#"{{"openProjects":{open}}}"#));
        api.snapshot = num_of(get(&r, "snapshot"));
        let Value::Array(projects) = get(&r, "projects") else { panic!("no projects") };
        api.projects = configs
            .iter()
            .map(|config| {
                let project = projects
                    .iter()
                    .find(|p| str_of(get(p, "configFileName")) == *config)
                    .unwrap_or_else(|| panic!("no project for {config}"));
                num_of(get(project, "handle"))
            })
            .collect();
        api
    }

    fn one(db: tsrs_compiler::ProgramDb<'db>, source: &str, options: &str) -> Api<'db> {
        Api::new(db, &[("/tsconfig.json", options), ("/index.ts", source)], &["/tsconfig.json"])
    }

    fn call(&self, method: &str, params: &str) -> Result<Value, String> {
        match self.session.handle_request(method, params.as_bytes()) {
            Ok(Response::Json(text)) => Ok(json::unmarshal(&text).unwrap()),
            Ok(Response::Binary(b)) => panic!("{method}: unexpected binary ({} bytes)", b.len()),
            Err(e) => Err(e.to_string()),
        }
    }

    fn json(&self, method: &str, params: &str) -> Value {
        self.call(method, params).unwrap_or_else(|e| panic!("{method}({params}): {e}"))
    }

    /// A request on the `project`-th opened project: `{"snapshot":S,"project":P,<extra>}`.
    fn on(&self, project: usize, method: &str, extra: &str) -> Result<Value, String> {
        let params = format!(
            r#"{{"snapshot":{},"project":{},{extra}}}"#,
            self.snapshot, self.projects[project]
        );
        self.call(method, &params)
    }

    fn ok(&self, method: &str, extra: &str) -> Value {
        self.on(0, method, extra).unwrap_or_else(|e| panic!("{method}({extra}): {e}"))
    }

    fn file(&self, name: &str) -> P<'db, SourceFile<'db>> {
        let sd = self.session.snapshot_data(self.snapshot).unwrap();
        let program = sd.get_program(tsrs_project::Handle(self.projects[0])).unwrap();
        program.get_source_file(name).unwrap()
    }

    /// The nodes of `kind` in `/index.ts`, in the order upstream's `forEachChild` walk visits them.
    fn nodes(&self, kinds: &[Kind]) -> Vec<P<'db, Node<'db>>> {
        fn visit<'db>(node: P<'db, Node<'db>>, kinds: &[Kind], out: &mut Vec<P<'db, Node<'db>>>) {
            node.for_each_child(&mut |child: P<Node>| {
                if kinds.contains(&child.kind()) {
                    out.push(child);
                }
                visit(child, kinds, out);
                false
            });
        }
        let mut out = Vec::new();
        visit(self.file("/index.ts").as_node(), kinds, &mut out);
        out
    }

    fn symbol_at(&self, project: usize, file: &str, position: usize) -> Value {
        self.on(
            project,
            "getSymbolAtPosition",
            &format!(r#""file":"{file}","position":{position}"#),
        )
        .unwrap()
    }

    fn type_string(&self, t: &Value) -> String {
        str_of(&self.ok("typeToString", &format!(r#""type":{}"#, num_of(get(t, "id"))))).to_string()
    }
}

/// The request handle of `node` (`"<index>.#<sourceFileID>"`).
fn handle<'db>(node: P<'db, Node<'db>>) -> String {
    let file = tsrs_ast::get_source_file_of_node(node).unwrap();
    let table = tsrs_api_codec::build_node_index_table(file.get());
    format!("{}.#{}", table.get_index(get_node_id(node)), get_node_id(file.as_node()).0)
}

fn reference(symbol: &Value) -> String {
    json::marshal(get(symbol, "reference")).unwrap()
}

fn references(symbols: &Value) -> Vec<String> {
    let Value::Array(symbols) = symbols else { panic!("not an array: {symbols:?}") };
    symbols.iter().map(reference).collect()
}

#[test]
fn root_symbols_follow_synthetic_union_and_mapped_properties_to_their_declarations() {
    tsrs_compiler::with_session(|db| {
        const SOURCE: &str = "
interface A { value: string }
interface B { value: number }
declare const union: A | B;
declare const mapped: { [K in keyof A]: A[K] };
union.value;
mapped.value;
";
        let api = Api::one(db, SOURCE, "{}");
        let a = api.symbol_at(0, "/index.ts", "\ninterface ".len());
        let declared = api.ok("getDeclaredTypeOfSymbol", &format!(r#""symbol":{}"#, reference(&a)));
        let a_value = api.ok(
            "getPropertyOfType",
            &format!(r#""type":{},"name":"value""#, num_of(get(&declared, "id"))),
        );
        let at = |needle: &str, prefix: &str| {
            api.symbol_at(0, "/index.ts", SOURCE.find(needle).unwrap() + prefix.len())
        };
        let union = at("union.value", "union.");
        let mapped = at("mapped.value", "mapped.");
        let roots = api.ok("getRootSymbols", &format!(r#""symbol":{}"#, reference(&union)));
        let Value::Array(roots) = &roots else { panic!("{roots:?}") };
        assert_eq!(roots.len(), 2);
        assert_eq!(reference(&roots[0]), reference(&a_value));
        assert_eq!(str_of(get(&roots[1], "name")), "value");
        assert_ne!(reference(&roots[1]), reference(&a_value));
        for symbol in [&mapped, &a_value] {
            assert_eq!(
                references(
                    &api.ok("getRootSymbols", &format!(r#""symbol":{}"#, reference(symbol)))
                ),
                [reference(&a_value)]
            );
        }
    });
}

#[test]
fn root_symbols_of_a_shared_file_symbol_through_each_requesting_checker() {
    tsrs_compiler::with_session(|db| {
        let api = Api::new(
            db,
            &[
                ("/a/tsconfig.json", r#"{"files":["../shared.ts"]}"#),
                ("/b/tsconfig.json", r#"{"files":["../shared.ts"]}"#),
                ("/shared.ts", "export interface Shared { value: string }"),
            ],
            &["/a/tsconfig.json", "/b/tsconfig.json"],
        );
        let position = "export interface Shared { ".len();
        let symbol = reference(&api.symbol_at(0, "/shared.ts", position));
        assert_eq!(symbol, reference(&api.symbol_at(1, "/shared.ts", position)));
        for project in 0..2 {
            let roots =
                api.on(project, "getRootSymbols", &format!(r#""symbol":{symbol}"#)).unwrap();
            assert_eq!(references(&roots), std::slice::from_ref(&symbol));
        }
    });
}

#[test]
fn type_arguments_for_resolved_signatures_are_inferred_explicit_or_defaulted() {
    tsrs_compiler::with_session(|db| {
        let api = Api::one(
            db,
            r#"
declare function f<T, U = number>(value?: T): [T, U];
declare function plain(): void;
f("inferred");
f<boolean>(true);
f();
plain();
"#,
            r#"{"compilerOptions":{"strict":true}}"#,
        );
        let mut results = Vec::new();
        for call in api.nodes(&[Kind::CallExpression]) {
            let signature =
                api.ok("getResolvedSignature", &format!(r#""location":"{}""#, handle(call)));
            let types = api.ok(
                "getTypeArgumentsForResolvedSignature",
                &format!(r#""objectId":{}"#, num_of(get(&signature, "id"))),
            );
            let Value::Array(types) = types else { panic!("{types:?}") };
            results.push(types.iter().map(|t| api.type_string(t)).collect::<Vec<_>>());
        }
        assert_eq!(
            results,
            [
                vec!["string", "number"],
                vec!["boolean", "number"],
                vec!["unknown", "number"],
                vec![]
            ]
        );
    });
}

#[test]
fn type_of_assignment_pattern_rejects_object_literals_that_are_not_patterns() {
    tsrs_compiler::with_session(|db| {
        let api = Api::one(db, "const value = {};", "{}");
        let [literal] = api.nodes(&[Kind::ObjectLiteralExpression])[..] else { panic!() };
        assert_eq!(
            api.on(
                0,
                "getTypeOfAssignmentPattern",
                &format!(r#""location":"{}""#, handle(literal))
            )
            .unwrap_err(),
            "api: invalid request: expected an object or array assignment pattern in an assignment or for-of initializer"
        );
    });
}

#[test]
fn type_of_assignment_pattern_for_object_nested_array_and_for_of_patterns() {
    tsrs_compiler::with_session(|db| {
        let api = Api::one(
            db,
            "
declare const source: { nested: { value: number } };
declare const tuple: [string, { value: number }];
declare const items: { value: number }[];
let value: number, text: string;
({ nested: { value } } = source);
[text, { value }] = tuple;
for ({ value } of items) {}
",
            r#"{"compilerOptions":{"strict":true}}"#,
        );
        let types: Vec<String> = api
            .nodes(&[Kind::ObjectLiteralExpression, Kind::ArrayLiteralExpression])
            .into_iter()
            .map(|pattern| {
                let t = api.ok(
                    "getTypeOfAssignmentPattern",
                    &format!(r#""location":"{}""#, handle(pattern)),
                );
                api.type_string(&t)
            })
            .collect();
        assert_eq!(
            types,
            [
                "{ nested: { value: number; }; }",
                "{ value: number; }",
                "[string, { value: number; }]",
                "{ value: number; }",
                "{ value: number; }"
            ]
        );
    });
}

#[test]
fn symbols_of_a_parameter_property_are_the_parameter_and_the_property() {
    tsrs_compiler::with_session(|db| {
        const SOURCE: &str =
            "class C { constructor(public __value: string) { __value; this.__value; } }";
        let api = Api::one(db, SOURCE, "{}");
        let [parameter] = api.nodes(&[Kind::Parameter])[..] else { panic!() };
        let result = api.ok(
            "getSymbolsOfParameterPropertyDeclaration",
            &format!(r#""location":"{}""#, handle(parameter)),
        );
        let (param, property) = (get(&result, "parameter"), get(&result, "property"));
        assert_ne!(reference(param), reference(property));
        // The escaped name; the client unescapes it.
        assert_eq!(str_of(get(param, "name")), "___value");
        assert_eq!(str_of(get(property, "name")), "___value");
        assert_eq!(
            reference(param),
            reference(&api.symbol_at(0, "/index.ts", SOURCE.find("__value;").unwrap()))
        );
        let name = parameter.name().unwrap();
        assert_eq!(
            reference(property),
            reference(&api.ok("getSymbolAtLocation", &format!(r#""location":"{}""#, handle(name))))
        );
        // Go's request checks: a parameter that is no property, and a node that is no parameter.
        let api = Api::one(db, "class C { constructor(plain: string) {} }", "{}");
        let [plain] = api.nodes(&[Kind::Parameter])[..] else { panic!() };
        let [class] = api.nodes(&[Kind::ClassDeclaration])[..] else { panic!() };
        for node in [plain, class] {
            assert_eq!(
                api.on(
                    0,
                    "getSymbolsOfParameterPropertyDeclaration",
                    &format!(r#""location":"{}""#, handle(node))
                )
                .unwrap_err(),
                "api: invalid request: expected a parameter property with an identifier name"
            );
        }
    });
}

#[test]
fn valid_property_access_checks_existence_and_accessibility() {
    tsrs_compiler::with_session(|db| {
        let api = Api::one(
            db,
            "
class C {
    public visible = 1;
    private secret = 2;
    protected inherited = 3;
    method() { this.visible; }
}
new C().visible;
declare const anything: any;
anything.unknown;
",
            "{}",
        );
        let accesses = api.nodes(&[Kind::PropertyAccessExpression]);
        assert_eq!(accesses.len(), 3);
        for name in ["visible", "secret", "inherited", "missing"] {
            let results: Vec<bool> = accesses
                .iter()
                .map(|&node| {
                    api.ok(
                        "isValidPropertyAccess",
                        &format!(r#""location":"{}","propertyName":"{name}""#, handle(node)),
                    ) == Value::Bool(true)
                })
                .collect();
            let expected = match name {
                "visible" => [true, true, true],
                "missing" => [false, false, true],
                _ => [true, false, true],
            };
            assert_eq!(results, expected, "{name}");
        }
        let [class] = api.nodes(&[Kind::ClassDeclaration])[..] else { panic!() };
        assert_eq!(
            api.on(
                0,
                "isValidPropertyAccess",
                &format!(r#""location":"{}","propertyName":"visible""#, handle(class))
            )
            .unwrap_err(),
            "api: invalid request: expected a property access, qualified name, or import type"
        );
    });
}

#[test]
fn optional_parameters_include_defaults_after_required_ones_and_omitted_iife_arguments() {
    tsrs_compiler::with_session(|db| {
        let api = Api::one(
            db,
            "
function f(required: number, optional?: string) {}
function g(before = 1, required: number, after = 2, ...rest: number[]) {}
(function (provided, omitted, ...rest) {})(1);
",
            "{}",
        );
        let optional: Vec<bool> = api
            .nodes(&[Kind::Parameter])
            .into_iter()
            .map(|node| {
                api.ok("isOptionalParameter", &format!(r#""location":"{}""#, handle(node)))
                    == Value::Bool(true)
            })
            .collect();
        assert_eq!(optional, [false, true, false, false, true, false, false, true, false]);
        let [f] = api.nodes(&[Kind::FunctionDeclaration])[..1] else { panic!() };
        assert_eq!(
            api.on(0, "isOptionalParameter", &format!(r#""location":"{}""#, handle(f)))
                .unwrap_err(),
            "api: invalid request: expected a parameter declaration"
        );
    });
}
