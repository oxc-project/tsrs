// The checker's node builder and formatting requests through a real sync (MessagePack) session, with the
// expectations of upstream's API tests for them (packages/typescript/test/sync/api.test.ts, added with
// microsoft/TypeScript#65585): nodes come back as the encoder's bytes and are printed with `printNode`, as the
// client does.

use std::sync::Arc;

use tsrs_api::checker::base64_encode;
use tsrs_api::{Handler, Response, Session, SessionOptions};
use tsrs_ast::{Kind, SymbolFlags, get_node_id};
use tsrs_checker::{Flags as NodeBuilderFlags, SymbolFormatFlags, TypeFormatFlags};
use tsrs_core::json::{self, Value};
use tsrs_vfs::{FS, bundled, vfstest};

use crate::common::{get, num_of, quote, request_handle, str_of};

struct Api<'db> {
    session: Arc<Session<'db>>,
    snapshot: u64,
    project: u64,
    source: &'static str,
}

impl<'db> Api<'db> {
    /// upstream `spawnAPI({ "/tsconfig.json": "{}", "/main.ts": source })` and a snapshot of that project.
    fn new(db: tsrs_compiler::ProgramDb<'db>, source: &'static str) -> Api<'db> {
        let fs: Arc<dyn FS> = Arc::new(bundled::wrap_fs(vfstest::from_map(
            [("/tsconfig.json", "{}"), ("/main.ts", source)]
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string())),
            false,
        )));
        let session =
            Session::new(db, SessionOptions::new("/".to_string(), bundled::lib_path(), fs, true));
        let mut api = Api { session, snapshot: 0, project: 0, source };
        let r = api.json("createSnapshot", r#"{"openProjects":["/tsconfig.json"]}"#);
        api.snapshot = num_of(get(&r, "snapshot"));
        api.project = num_of(get(&r, "projects.0.handle"));
        api
    }

    fn request(&self, method: &str, params: &str) -> Result<Response, String> {
        self.session.handle_request(method, params.as_bytes()).map_err(|e| e.to_string())
    }

    fn json(&self, method: &str, params: &str) -> Value {
        match self.request(method, params) {
            Ok(Response::Json(text)) => json::unmarshal(&text).unwrap(),
            other => panic!("{method}({params}): {other:?}"),
        }
    }

    /// `{"snapshot":S,"project":P,<extra>}`
    fn sp(&self, extra: &str) -> String {
        format!(r#"{{"snapshot":{},"project":{},{extra}}}"#, self.snapshot, self.project)
    }

    /// The request handle of `/main.ts` itself (upstream passes `program.getSourceFile("/main.ts")`).
    fn file(&self) -> String {
        let sd = self.session.snapshot_data(self.snapshot).unwrap();
        let program = sd.get_program(tsrs_project::Handle(self.project)).unwrap();
        let file = program.get_source_file("/main.ts").unwrap();
        format!("1.#{}", get_node_id(file.as_node()).0)
    }

    fn position(&self, needle: &str) -> usize {
        self.source[..self.source.find(needle).unwrap()].encode_utf16().count()
    }

    fn symbol_at(&self, needle: &str) -> String {
        let params = self.sp(&format!(r#""file":"/main.ts","position":{}"#, self.position(needle)));
        json::marshal(get(&self.json("getSymbolAtPosition", &params), "reference")).unwrap()
    }

    fn type_at(&self, needle: &str) -> u64 {
        let params = self.sp(&format!(r#""file":"/main.ts","position":{}"#, self.position(needle)));
        num_of(get(&self.json("getTypeAtPosition", &params), "id"))
    }

    fn signature(&self, needle: &str, kind: u32) -> u64 {
        let params = self.sp(&format!(r#""type":{},"kind":{kind}"#, self.type_at(needle)));
        num_of(get(&self.json("getSignaturesOfType", &params), "0.id"))
    }

    fn string(&self, method: &str, extra: &str) -> String {
        str_of(&self.json(method, &self.sp(extra))).to_string()
    }

    fn error(&self, method: &str, extra: &str) -> String {
        match self.request(method, &self.sp(extra)) {
            Err(e) => e,
            Ok(r) => panic!("{method}: expected an error, got {r:?}"),
        }
    }

    fn print(&self, data: &str) -> String {
        str_of(&self.json("printNode", &format!(r#"{{"data":{}}}"#, quote(data)))).to_string()
    }

    /// A node response: Go's `RawBinary`, empty for no node. Returns the node's kind and printed text.
    fn node(
        &self,
        db: tsrs_compiler::ProgramDb<'db>,
        method: &str,
        extra: &str,
    ) -> Option<(Kind, String)> {
        let Ok(Response::Binary(bytes)) = self.request(method, &self.sp(extra)) else {
            panic!("{method}({extra}): expected a binary response");
        };
        if bytes.is_empty() {
            return None;
        }
        let kind = tsrs_api_codec::decode_nodes(db, &bytes).unwrap().root().kind();
        Some((kind, self.print(&base64_encode(&bytes))))
    }
}

fn signed(v: &Value) -> i64 {
    match v {
        Value::Number(n) => *n as i64,
        other => panic!("not a number: {other:?}"),
    }
}

#[test]
fn symbol_to_string_with_enclosing_declaration_meaning_and_flags() {
    tsrs_compiler::with_session(|db| {
        let api = Api::new(
            db,
            "namespace N { export class Box<T> { value!: T; } } let box: N.Box<string>;",
        );
        let symbol = api.symbol_at("Box");
        let file = api.file();
        assert_eq!(api.string("symbolToString", &format!(r#""symbol":{symbol}"#)), "Box");
        let ty = SymbolFlags::Type.bits();
        let none = SymbolFormatFlags::None.bits();
        assert_eq!(
            api.string(
                "symbolToString",
                &format!(r#""symbol":{symbol},"location":"{file}","meaning":{ty},"flags":{none}"#)
            ),
            "N.Box"
        );
        let member = api.symbol_at("value");
        let value = SymbolFlags::Value.bits();
        let flags = (SymbolFormatFlags::WriteTypeParametersOrArguments
            | SymbolFormatFlags::AllowAnyNodeKind)
            .bits();
        assert_eq!(
            api.string(
                "symbolToString",
                &format!(
                    r#""symbol":{member},"location":"{file}","meaning":{value},"flags":{flags}"#
                )
            ),
            "N.Box<T>.value"
        );
        let flags = SymbolFormatFlags::DoNotIncludeSymbolChain.bits();
        assert_eq!(
            api.string(
                "symbolToString",
                &format!(r#""symbol":{symbol},"location":"{file}","meaning":{ty},"flags":{flags}"#)
            ),
            "Box"
        );
    });
}

#[test]
fn signature_to_string_formats_call_and_construct_signatures() {
    tsrs_compiler::with_session(|db| {
        let api = Api::new(
            db,
            "declare const fn: (x: string) => string[]; declare const ctor: new (x: number) => object;",
        );
        let file = api.file();
        let signature = api.signature("fn:", 0);
        assert_eq!(
            api.string("signatureToString", &format!(r#""signature":{signature}"#)),
            "(x: string): string[]"
        );
        let arrow = TypeFormatFlags::WriteArrowStyleSignature.bits();
        assert_eq!(
            api.string(
                "signatureToString",
                &format!(r#""signature":{signature},"location":"{file}","flags":{arrow}"#)
            ),
            "(x: string) => string[]"
        );
        let construct = api.signature("ctor:", 1);
        assert_eq!(
            api.string("signatureToString", &format!(r#""signature":{construct}"#)),
            "new (x: number): object"
        );
    });
}

#[test]
fn symbol_to_entity_name_returns_a_qualified_printable_name() {
    tsrs_compiler::with_session(|db| {
        let api = Api::new(db, "namespace N { export interface Item {} } let item: N.Item;");
        let file = api.file();
        let symbol = api.symbol_at("Item");
        let ty = SymbolFlags::Type.bits();
        assert_eq!(
            api.node(
                db,
                "symbolToEntityName",
                &format!(r#""symbol":{symbol},"meaning":{ty},"location":"{file}""#)
            ),
            Some((Kind::QualifiedName, "N.Item".to_string()))
        );
        assert_eq!(
            api.node(db, "symbolToEntityName", &format!(r#""symbol":{symbol},"meaning":{ty}"#)),
            Some((Kind::Identifier, "Item".to_string()))
        );
    });
}

#[test]
fn symbol_to_expression_returns_a_property_access_for_a_qualified_value() {
    tsrs_compiler::with_session(|db| {
        let api = Api::new(db, "namespace N { export const value = 1; }");
        let file = api.file();
        let symbol = api.symbol_at("value");
        let value = SymbolFlags::Value.bits();
        assert_eq!(
            api.node(
                db,
                "symbolToExpression",
                &format!(r#""symbol":{symbol},"meaning":{value},"location":"{file}""#)
            ),
            Some((Kind::PropertyAccessExpression, "N.value".to_string()))
        );
    });
}

#[test]
fn symbol_to_parameter_declaration_preserves_optional_and_rest_parameters() {
    tsrs_compiler::with_session(|db| {
        let api = Api::new(db, "declare function fn(first?: string, ...rest: number[]): void;");
        let file = api.file();
        for (name, expected) in [("first", "first?: string"), ("rest", "...rest: number[]")] {
            let symbol = api.symbol_at(name);
            assert_eq!(
                api.node(
                    db,
                    "symbolToParameterDeclaration",
                    &format!(r#""symbol":{symbol},"location":"{file}""#)
                ),
                Some((Kind::Parameter, expected.to_string()))
            );
        }
    });
}

#[test]
fn symbol_to_type_parameter_declarations_preserve_constraints_and_defaults() {
    tsrs_compiler::with_session(|db| {
        let api = Api::new(
            db,
            r#"interface Box<T extends string = "default", U = T> {} interface Plain {}"#,
        );
        let symbol = api.symbol_at("Box");
        let declarations = api
            .json("symbolToTypeParameterDeclarations", &api.sp(&format!(r#""symbol":{symbol}"#)));
        let Value::Array(declarations) = declarations else { panic!("{declarations:?}") };
        let printed: Vec<String> =
            declarations.iter().map(|d| api.print(str_of(get(d, "data")))).collect();
        assert_eq!(printed, [r#"T extends string = "default""#, "U = T"]);
        // A symbol without type parameters: Go's nil slice, which the client reads as `undefined`.
        let plain = api.symbol_at("Plain");
        assert_eq!(
            api.json("symbolToTypeParameterDeclarations", &api.sp(&format!(r#""symbol":{plain}"#))),
            Value::Array(Vec::new())
        );
    });
}

#[test]
fn type_parameter_to_declaration_preserves_constraints_and_defaults() {
    tsrs_compiler::with_session(|db| {
        let api = Api::new(db, r#"interface Box<T extends string = "default"> { value: T; }"#);
        let ty = api.type_at("Box");
        let parameters =
            api.json("getTypeParametersOfType", &api.sp(&format!(r#""objectId":{ty}"#)));
        let parameter = num_of(get(&parameters, "0.id"));
        assert_eq!(
            api.node(db, "typeParameterToDeclaration", &format!(r#""type":{parameter}"#)),
            Some((Kind::TypeParameter, r#"T extends string = "default""#.to_string()))
        );
        assert_eq!(
            api.error("typeParameterToDeclaration", &format!(r#""type":{ty}"#)),
            "api: client error: expected a type parameter"
        );
    });
}

#[test]
fn index_info_to_index_signature_declaration_preserves_the_parameter_name_and_readonly_modifier() {
    tsrs_compiler::with_session(|db| {
        let api = Api::new(db, "interface Map { readonly [key: string]: number[]; }");
        let ty = api.type_at("Map");
        let infos = api.json("getIndexInfosOfType", &api.sp(&format!(r#""type":{ty}"#)));
        let key_type = num_of(get(&infos, "0.keyType.id"));
        let value_type = num_of(get(&infos, "0.valueType.id"));
        let declaration = request_handle(str_of(get(&infos, "0.declaration")));
        assert_eq!(
        api.node(db,
            "indexInfoToIndexSignatureDeclaration",
            &format!(
                r#""keyType":{key_type},"valueType":{value_type},"isReadonly":true,"declaration":"{declaration}""#
            )
        ),
        Some((Kind::IndexSignature, "readonly [key: string]: number[];".to_string()))
    );
        let generic = NodeBuilderFlags::WriteArrayAsGenericType.bits();
        assert_eq!(
        api.node(db,
            "indexInfoToIndexSignatureDeclaration",
            &format!(
                r#""keyType":{key_type},"valueType":{value_type},"isReadonly":false,"flags":{generic}"#
            )
        ),
        Some((Kind::IndexSignature, "[x: string]: Array<number>;".to_string()))
    );
        // Go checks the declaration it is given.
        assert_eq!(
            api.error(
                "indexInfoToIndexSignatureDeclaration",
                &format!(
                    r#""keyType":{key_type},"valueType":{value_type},"declaration":"{}""#,
                    api.file()
                )
            ),
            "api: client error: expected an index signature declaration with one parameter"
        );
    });
}

#[test]
fn type_predicate_to_string_formats_ordinary_and_assertion_predicates() {
    tsrs_compiler::with_session(|db| {
        let api = Api::new(
            db,
            "
            declare function strings(x: unknown): x is string[];
            declare function assertValue(x: unknown): asserts x;
            declare function assertStrings(x: unknown): asserts x is string[];
            interface Guard { check(): this is Guard; assert(): asserts this; }
        ",
        );
        let file = api.file();
        for (name, expected) in [
            ("strings(", "x is string[]"),
            ("assertValue(", "asserts x"),
            ("assertStrings(", "asserts x is string[]"),
            ("check(", "this is Guard"),
            ("assert(", "asserts this"),
        ] {
            let signature = api.signature(name, 0);
            let predicate = api.json(
                "getTypePredicateOfSignature",
                &api.sp(&format!(r#""signature":{signature}"#)),
            );
            let Value::Object(o) = &predicate else { panic!("{predicate:?}") };
            let parameter_name =
                o.get("parameterName").map(|n| format!(r#","parameterName":{}"#, quote(str_of(n))));
            let type_id = o.get("type").map(|t| format!(r#","type":{}"#, num_of(get(t, "id"))));
            let extra = format!(
                r#""kind":{},"parameterIndex":{}{}{}"#,
                num_of(get(&predicate, "kind")),
                signed(get(&predicate, "parameterIndex")),
                parameter_name.unwrap_or_default(),
                type_id.unwrap_or_default()
            );
            assert_eq!(api.string("typePredicateToString", &extra), expected, "{name}");
            if name == "strings(" {
                let generic = TypeFormatFlags::WriteArrayAsGenericType.bits();
                assert_eq!(
                    api.string(
                        "typePredicateToString",
                        &format!(r#"{extra},"location":"{file}","flags":{generic}"#)
                    ),
                    "x is Array<string>"
                );
            }
        }
        // Go's checks of a predicate the client builds.
        for (extra, error) in [
            (r#""kind":4"#, "invalid type predicate kind"),
            (r#""kind":-1"#, "invalid type predicate kind"),
            (r#""kind":1"#, "identifier type predicate requires a parameter name"),
            (r#""kind":3"#, "identifier type predicate requires a parameter name"),
            (r#""kind":0"#, "non-assertion type predicate requires a type"),
            (r#""kind":1,"parameterName":"x""#, "non-assertion type predicate requires a type"),
        ] {
            assert_eq!(
                api.error("typePredicateToString", extra),
                format!("api: client error: {error}"),
                "{extra}"
            );
        }
        assert_eq!(api.string("typePredicateToString", r#""kind":2"#), "asserts this");
        assert_eq!(
            api.string("typePredicateToString", r#""kind":3,"parameterName":"value""#),
            "asserts value"
        );
    });
}
