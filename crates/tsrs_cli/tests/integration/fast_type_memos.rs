// Fast-mode steady-state memos for `get_index_type` (`index_type_memo`), `is_generic_mapped_type`
// (`generic_mapped_memo`), and verified top-level
// `TypeAlias` union/intersection/indexed-access instantiations (`resolving_alias_memo`).
//
// Each case verifies that `--fast` matches default mode byte-for-byte across checker counts and random schedules:
// 1. Cartesian-product remapped intersections (`(R_i & O_j)` over an N-member union) with top-level helper aliases
//    evaluated across every property key of every entity.
// 2. Local type aliases capturing an outer type parameter inside a generic function are never conflated across
//    different outer arguments.
// 3. Conditional type aliases that reduce to a union on a constrained parameter still diverge properly under `never`
//    vs literal instantiations.
// 4. Instantiation-budget (TS2589) preservation: a repeated `keyof` over a large Cartesian union that crosses the
//    5,000,000 instantiation limit still reports TS2589 in `--fast` at the same site as default mode.
// 5. The `keyof` memo of default mode (`keyofmemo.rs`) prints what `TSRS_KEYOF_MEMO=0` prints on all of these, and its
//    shadow mode confirms every hit, of which each has at least one.

use std::fmt::Write as _;
use std::path::Path;
use std::process::Command;

fn run_tsrs(dir: &Path, args: &[&str]) -> (i32, String) {
    let (code, stdout, _) = run_tsrs_with_keyof_memo(dir, args, "1");
    (code, stdout)
}

fn assert_keyof_memo_is_exact(dir: &Path, expected: &(i32, String)) {
    let (code, stdout, _) = run_tsrs_with_keyof_memo(dir, &["--singleThreaded"], "0");
    assert_eq!(&(code, stdout), expected, "TSRS_KEYOF_MEMO=0");
    let (code, stdout, stderr) = run_tsrs_with_keyof_memo(dir, &["--singleThreaded"], "shadow");
    assert_eq!(&(code, stdout), expected, "TSRS_KEYOF_MEMO=shadow");
    let hits: u64 = stderr
        .lines()
        .find_map(|l| l.strip_prefix("tsrs: keyof memo shadow: ")?.split(' ').next()?.parse().ok())
        .unwrap_or_else(|| panic!("no shadow mode total: {stderr}"));
    assert!(hits > 0, "the keyof memo had no hit");
}

/// The exit code, stdout and stderr.
fn run_tsrs_with_keyof_memo(dir: &Path, args: &[&str], memo: &str) -> (i32, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_tsrs"))
        .current_dir(dir)
        .args(["-p", ".", "--noEmit", "--incremental", "false", "--pretty", "false"])
        .args(args)
        .env_remove("TSRS_FAST")
        .env_remove("TSRS_CHECKER_ASSIGNMENT")
        .env_remove("TSRS_HISTORY")
        .env("TSRS_KEYOF_MEMO", memo)
        .output()
        .expect("run tsrs");
    let code = out.status.code().unwrap_or(-1);
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(matches!(code, 0 | 2), "{} {args:?}: exit {code}\nstderr: {stderr}", dir.display());
    (code, String::from_utf8(out.stdout).unwrap(), stderr)
}

fn write_tsconfig(dir: &Path, files: &[&str]) {
    let list = files.iter().map(|f| format!(r#""{f}""#)).collect::<Vec<_>>().join(",");
    std::fs::write(
        dir.join("tsconfig.json"),
        format!(
            r#"{{"compilerOptions":{{"strict":true,"noEmit":true,"target":"es2022","skipLibCheck":true,"types":[]}},"files":[{list}]}}"#
        ),
    )
    .unwrap();
}

// Two-half homomorphic remapped intersection (`ReqData<T, C>`) in the shape of MikroORM's `RequiredEntityData`, with
// top-level union/indexed-access helper aliases (`ProbablyOpt<T>`, `NullableKeys<T>`) evaluated on every key.
const CARTESIAN_TYPES_HEADER: &str = r"
declare const optBrand: unique symbol;
export type Opt<T> = T & { [optBrand]?: true };
export type Raw = { __raw: true };

type ExplicitlyOpt<T> = { [K in keyof T]: T[K] extends { [optBrand]?: true } ? K : never }[keyof T];
type NullableKeys<T, V = null> = { [K in keyof T]: unknown extends T[K] ? never : V extends T[K] ? K : never }[keyof T];
type ProbablyOpt<T> = ExplicitlyOpt<T> | NullableKeys<T, null | undefined>;
type CleanKey<T, K extends keyof T> = T[K] extends (...args: any[]) => any ? never : K;
type IsOpt<T, K extends keyof T> = K extends ProbablyOpt<T> ? true : false;
type ReqKeys<T, K extends keyof T> = IsOpt<T, K> extends false ? CleanKey<T, K> : never;
type OptKeys<T, K extends keyof T> = IsOpt<T, K> extends false ? never : CleanKey<T, K>;

export type ReqData<T, C extends boolean = false> = {
  [K in keyof T as ReqKeys<T, K>]: C extends true ? T[K] | string : T[K] | Raw;
} & {
  [K in keyof T as OptKeys<T, K>]?: C extends true ? T[K] | string | null : T[K] | Raw | null;
};

export type IsSubset<T, U> = keyof U extends keyof T
  ? {}
  : { [K in keyof U as K extends keyof T ? never : K]: never };

export interface Manager {
  create<
    Entity extends object,
    Convert extends boolean = false,
    Data extends ReqData<Entity, Convert> = ReqData<Entity, Convert>,
  >(
    entity: new () => Entity,
    data: Data & IsSubset<ReqData<Entity, Convert>, Data>,
  ): Entity;
}
";

#[test]
fn fast_type_memos_match_default_on_cartesian_mapped_unions_and_local_aliases() {
    let dir = std::env::temp_dir().join(format!("tsrs-fast-type-memos-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    // Build a 12-entity union (144 Cartesian remapped intersections >= 16, safely below TS2590's 100k limit)
    // with a two-half homomorphic remapped intersection (`ReqData<T, C>`) and top-level union/indexed-access
    // helper aliases (`ProbablyOpt<T>`, `NullableKeys<T>`) evaluated on every key.
    let mut types_ts = String::from(CARTESIAN_TYPES_HEADER);
    let mut union_parts = Vec::new();
    for i in 0..12 {
        writeln!(
            types_ts,
            "export class Ent{i} {{ id!: string; f{i}!: number; opt{i}!: Opt<string>; nul{i}!: number | null; m{i}(): void {{}} }}"
        )
        .unwrap();
        union_parts.push(format!("Ent{i}"));
    }
    writeln!(types_ts, "export type AnyEnt = {};", union_parts.join(" | ")).unwrap();
    writeln!(types_ts, "export class Holder {{ id!: string; rel!: AnyEnt | null; }}").unwrap();
    std::fs::write(dir.join("types.ts"), &types_ts).unwrap();

    // Case A: valid and invalid nested `em.create` calls exercising Cartesian `keyof ReqData<AnyEnt, Convert>`,
    // plus adversarial local alias capturing an outer type param `K` and a conditional alias reducing on `never`.
    let use_ts = r"
import { Manager, Holder, Ent0, Ent1 } from './types';

declare const em: Manager;

// Valid nested call (triggers keyof on 12x12 Cartesian union of remapped intersections):
em.create(Holder, {
  id: 'h1',
  rel: em.create(Ent0, { id: 'e0', f0: 1 }),
});

// Invalid extra property must still produce an error matching default mode:
em.create(Holder, {
  id: 'h2',
  rel: em.create(Ent1, { id: 'e1', f1: 2, nope: 123 }),
});

// Local type alias capturing outer type parameter `K`: must not conflate across calls with different `K`.
function checkLocal<K extends string>(k: K) {
  type Local<T> = (T extends string ? T : never) | K;
  const ok: Local<number> = k;
  const bad: Local<number> = 'unrelated';
  return [ok, bad];
}
checkLocal<'alpha'>('alpha');
checkLocal<'beta'>('beta');

// Conditional type alias partially reduced under a constrained type parameter, then instantiated with `never` vs `'a'`.
type CondAlias<T> = T extends string ? (T | number) : boolean;
function checkCond<T extends string>() {
  type U = CondAlias<T>;
  return null as unknown as { a: U };
}
const c1: CondAlias<'a'> = 'a';
const c2: CondAlias<never> = 1; // error: number is not assignable to never
void [checkCond, c1, c2];
";
    std::fs::write(dir.join("use.ts"), use_ts).unwrap();
    write_tsconfig(&dir, &["types.ts", "use.ts"]);

    let (default_code, default_out) = run_tsrs(&dir, &["--singleThreaded"]);
    assert_eq!(default_code, 2, "expected diagnostics in fixture");
    assert!(
        !default_out.contains("TS2590"),
        "fixture should stay below TS2590 union limit: {default_out}"
    );
    assert!(default_out.contains("use.ts(15,"), "expected extra-property error: {default_out}");
    assert!(default_out.contains("use.ts(22,"), "expected local-alias error: {default_out}");
    assert!(default_out.contains("use.ts(35,"), "expected CondAlias<never> error: {default_out}");
    assert_keyof_memo_is_exact(&dir, &(default_code, default_out.clone()));

    assert_eq!(
        run_tsrs(&dir, &["--fast", "--singleThreaded"]),
        (default_code, default_out.clone()),
        "--fast --singleThreaded"
    );
    for checkers in ["1", "2", "4"] {
        assert_eq!(
            run_tsrs(&dir, &["--fast", "--checkers", checkers]),
            (default_code, default_out.clone()),
            "--fast --checkers {checkers}"
        );
    }
    for seed in 1..=4 {
        let assignment = format!("random:{seed}");
        assert_eq!(
            run_tsrs(&dir, &["--fast", "--checkers", "2", "--checkerAssignment", &assignment]),
            (default_code, default_out.clone()),
            "--fast {assignment}"
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn fast_index_type_memo_preserves_ts2589_instantiation_budget() {
    let dir = std::env::temp_dir().join(format!("tsrs-fast-index-budget-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    // A large Cartesian union of two remapped halves (`R_i & O_j`) where each `get_index_type_for_mapped_type`
    // incurs hundreds of steady-state instantiations, crossing the 5,000,000 instantiation cap (TS2589).
    // `--fast` must still report TS2589 at the same site rather than hiding it behind the steady-state memo.
    let mut src = String::from(
        r"
declare const optBrand: unique symbol;
type Opt<T> = T & { [optBrand]?: true };
type ExplicitlyOpt<T> = { [K in keyof T]: T[K] extends { [optBrand]?: true } ? K : never }[keyof T];
type NullableKeys<T, V = null> = { [K in keyof T]: unknown extends T[K] ? never : V extends T[K] ? K : never }[keyof T];
type ProbablyOpt<T> = ExplicitlyOpt<T> | NullableKeys<T, null | undefined>;
type CleanKey<T, K extends keyof T> = T[K] extends (...args: any[]) => any ? never : K;
type IsOpt<T, K extends keyof T> = K extends ProbablyOpt<T> ? true : false;
type Remap1<T, K extends keyof T> = IsOpt<T, K> extends false ? CleanKey<T, K> : never;
type Remap2<T, K extends keyof T> = IsOpt<T, K> extends false ? never : CleanKey<T, K>;
type Split<T> = { [K in keyof T as Remap1<T, K>]: T[K] } & { [K in keyof T as Remap2<T, K>]?: T[K] };
",
    );
    let mut members = Vec::new();
    for i in 0..145 {
        let mut props = String::from("id: string; ");
        for j in 0..10 {
            write!(props, "a{j}_{i}: number; b{j}_{i}: Opt<string>; c{j}_{i}: number | null; ")
                .unwrap();
        }
        writeln!(src, "interface E{i} {{ {props}}}").unwrap();
        members.push(format!("E{i}"));
    }
    writeln!(src, "type Big = {};", members.join(" | ")).unwrap();
    // Wrap `keyof T` inside a generic conditional alias so `instantiation_depth > 0` across all
    // Cartesian members (matching `IsSubset<ReqData<Entity>, Data>`), allowing `instantiation_count`
    // to accumulate across `get_index_type_for_mapped_type` calls until it hits 5,000,000 (TS2589).
    writeln!(src, "type HasId<T> = 'id' extends keyof T ? 'ok' : never;").unwrap();
    writeln!(src, "type K = HasId<Split<Big>>;").unwrap();
    writeln!(src, "export const x: K = 'ok';").unwrap();
    std::fs::write(dir.join("index.ts"), &src).unwrap();
    write_tsconfig(&dir, &["index.ts"]);

    let (default_code, default_out) = run_tsrs(&dir, &["--singleThreaded"]);
    let (fast_code, fast_out) = run_tsrs(&dir, &["--fast", "--singleThreaded"]);
    assert_eq!(default_code, 2, "expected TS2589 in default mode: {default_out}");
    assert!(default_out.contains("TS2589"), "expected TS2589 in default mode: {default_out}");
    assert_keyof_memo_is_exact(&dir, &(default_code, default_out.clone()));
    assert_eq!(
        (fast_code, fast_out),
        (default_code, default_out),
        "--fast must preserve TS2589 when steady-state instantiations cross 5,000,000"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn fast_type_memos_keep_ts2589_on_cartesian_unions_near_the_limit() {
    // The 12-entity Cartesian fixture above stays under the 5,000,000 instantiation cap. One or two extra fields per
    // entity push the nested `em.create` call across it, so default mode reports TS2589 there. `--fast` must report
    // the same diagnostics: a cache hit that skipped counting instantiations would drop the TS2589.
    for extra in 1..=2 {
        let dir = std::env::temp_dir()
            .join(format!("tsrs-fast-type-memos-limit-{extra}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let mut types_ts = String::from(CARTESIAN_TYPES_HEADER);
        let mut union_parts = Vec::new();
        for i in 0..12 {
            let mut fields = String::new();
            for x in 0..extra {
                write!(fields, " x{x}_{i}!: number;").unwrap();
            }
            writeln!(
                types_ts,
                "export class Ent{i} {{ id!: string; f{i}!: number; opt{i}!: Opt<string>; nul{i}!: number | null;{fields} m{i}(): void {{}} }}"
            )
            .unwrap();
            union_parts.push(format!("Ent{i}"));
        }
        writeln!(types_ts, "export type AnyEnt = {};", union_parts.join(" | ")).unwrap();
        writeln!(types_ts, "export class Holder {{ id!: string; rel!: AnyEnt | null; }}").unwrap();
        std::fs::write(dir.join("types.ts"), &types_ts).unwrap();
        std::fs::write(
            dir.join("use.ts"),
            r"
import { Manager, Holder, Ent0, Ent1 } from './types';

declare const em: Manager;

em.create(Holder, {
  id: 'h1',
  rel: em.create(Ent0, { id: 'e0', f0: 1 }),
});

em.create(Holder, {
  id: 'h2',
  rel: em.create(Ent1, { id: 'e1', f1: 2, nope: 123 }),
});
",
        )
        .unwrap();
        write_tsconfig(&dir, &["types.ts", "use.ts"]);

        let (default_code, default_out) = run_tsrs(&dir, &["--singleThreaded"]);
        assert!(
            default_out.contains("TS2589"),
            "extra={extra}: expected TS2589 in default mode: {default_out}"
        );
        assert_keyof_memo_is_exact(&dir, &(default_code, default_out.clone()));
        assert_eq!(
            run_tsrs(&dir, &["--fast", "--singleThreaded"]),
            (default_code, default_out.clone()),
            "extra={extra}: --fast --singleThreaded"
        );
        assert_eq!(
            run_tsrs(&dir, &["--fast", "--checkers", "4"]),
            (default_code, default_out),
            "extra={extra}: --fast --checkers 4"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
